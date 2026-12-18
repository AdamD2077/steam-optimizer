//! Pinned achievements shown over a running game.
//!
//! This runs as its own process (`--pin-overlay`), started by the app.
//! Every few seconds it reads the settings, looks for a running game
//! that has pinned achievements, and shows up to three of them that are
//! not earned yet at the chosen spot on the screen. It takes no input.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, Region};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_shm, registry_handlers,
};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_callback, wl_output, wl_shm, wl_surface};
use wayland_client::{Connection, Dispatch, QueueHandle};

use crate::overlay::{self, Canvas, Content, Fonts};
use crate::settings::{self, Place};
use crate::steam;
use crate::steam::achievements::{self, Achievement};

/// At most this many are shown.
pub const MAX_SHOWN: usize = 3;
const EVERY: Duration = Duration::from_secs(2);
/// How long a preview stays.
const PREVIEW: Duration = Duration::from_secs(10);

/// One card, in logical pixels, and the room around the stack.
const CARD_WIDTH: f32 = 330.0;
const CARD_HEIGHT: f32 = 66.0;
const GAP: f32 = 8.0;
const PAD: f32 = 4.0;
/// Distance from the screen's edges.
const MARGIN: i32 = 24;

const PANEL: [f32; 3] = [10.0, 10.0, 10.0];
const LINE: [f32; 3] = [46.0, 94.0, 54.0];

/// What one card says.
#[derive(Debug, Clone, PartialEq)]
struct Card {
    name: String,
    detail: String,
    /// 0 to 1 for achievements the game counts towards.
    progress: Option<f32>,
    icon: Option<PathBuf>,
}

/// The pinned achievements still to earn, in the game's own order.
fn cards(appid: u32, items: &[Achievement], pinned: &std::collections::BTreeSet<String>) -> Vec<Card> {
    items
        .iter()
        .filter(|item| !item.unlocked() && pinned.contains(&item.id))
        .take(MAX_SHOWN)
        .map(|item| {
            let mut detail = if item.description.is_empty() { "Hidden".to_owned() } else { item.description.clone() };
            let progress = item.progress.filter(|(_, target)| *target > 0.0);
            if let Some((now, target)) = progress {
                detail = format!("{now:.0} / {target:.0} · {detail}");
            }
            Card {
                name: item.name.clone(),
                detail,
                progress: progress.map(|(now, target)| (now / target).clamp(0.0, 1.0) as f32),
                icon: crate::net::icon_file(appid, if item.icon_gray.is_empty() { &item.icon } else { &item.icon_gray }),
            }
        })
        .collect()
}

fn anchor(place: Place) -> Anchor {
    match place {
        Place::Off | Place::TopRight => Anchor::TOP | Anchor::RIGHT,
        Place::TopLeft => Anchor::TOP | Anchor::LEFT,
        Place::Top => Anchor::TOP,
        Place::Left => Anchor::LEFT,
        Place::Right => Anchor::RIGHT,
        Place::BottomLeft => Anchor::BOTTOM | Anchor::LEFT,
        Place::Bottom => Anchor::BOTTOM,
        Place::BottomRight => Anchor::BOTTOM | Anchor::RIGHT,
    }
}

/// The surface's size for this many cards, in logical pixels.
fn size(count: usize) -> (u32, u32) {
    let height = count as f32 * CARD_HEIGHT + count.saturating_sub(1) as f32 * GAP + PAD * 2.0;
    ((CARD_WIDTH + PAD * 2.0) as u32, height as u32)
}

type Picture = (Vec<[u8; 4]>, usize);

/// Seconds for one card to come in, and between one card and the next.
const ENTER: f32 = 0.35;
const STAGGER: f32 = 0.09;

/// The moment, in seconds since the cards appeared, when all are in.
fn settled(count: usize) -> f32 {
    ENTER + STAGGER * count.saturating_sub(1) as f32
}

/// Draw the cards as they look `age` seconds after they appeared: each
/// fades in and its bar fills, one after another.
fn draw(canvas: &mut Canvas, fonts: &Fonts, shown: &[(Card, Option<Picture>)], scale: f32, age: f32) {
    canvas.pixels.fill(0);
    let px = |value: f32| value * scale;
    for (index, (card, picture)) in shown.iter().enumerate() {
        let t = ((age - STAGGER * index as f32) / ENTER).clamp(0.0, 1.0);
        let here = 1.0 - (1.0 - t).powi(3);
        if here <= 0.0 {
            continue;
        }
        let top = PAD + index as f32 * (CARD_HEIGHT + GAP);
        let area = [px(PAD), px(top), px(PAD + CARD_WIDTH), px(top + CARD_HEIGHT)];
        // Square corners, like the app's own screens.
        let radius = 0.0;
        canvas.fill(area, PANEL, 0.96 * here, |x, y| overlay::rounded(x, y, area, radius));
        let inner = [area[0] + px(1.0), area[1] + px(1.0), area[2] - px(1.0), area[3] - px(1.0)];
        canvas.fill(area, LINE, here, |x, y| {
            overlay::rounded(x, y, area, radius) - overlay::rounded(x, y, inner, radius - px(1.0))
        });

        // The picture, in a square.
        let side = px(42.0);
        let box_ = [area[0] + px(12.0), area[1] + px(12.0), area[0] + px(12.0) + side, area[1] + px(12.0) + side];
        match picture {
            Some((pixels, across)) => {
                for y in box_[1] as usize..(box_[3].ceil() as usize).min(canvas.height) {
                    for x in box_[0] as usize..(box_[2].ceil() as usize).min(canvas.width) {
                        let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                        let cover = overlay::rounded(fx, fy, box_, 0.0);
                        let u = (((fx - box_[0]) / side) * *across as f32) as usize;
                        let v = (((fy - box_[1]) / side) * *across as f32) as usize;
                        let [r, g, b, a] = pixels[v.min(across - 1) * across + u.min(across - 1)];
                        canvas.blend(x, y, [f32::from(r), f32::from(g), f32::from(b)], cover * here * f32::from(a) / 255.0);
                    }
                }
            }
            None => canvas.fill(box_, overlay::RAISED, here, |x, y| overlay::rounded(x, y, box_, 0.0)),
        }

        let left = area[0] + px(66.0);
        let right = area[2] - px(14.0);
        let mut line = |font, text: &str, size: f32, down: f32, color| {
            Content::line(canvas, font, text, px(size), (left, area[1] + px(down)), right, right, color, here);
        };
        line(&fonts.semibold, &card.name, 14.0, 27.0, overlay::TEXT);
        line(&fonts.regular, &card.detail, 11.5, 45.0, overlay::MUTED);
        if let Some(progress) = card.progress {
            let track = [left, area[1] + px(54.0), right, area[1] + px(57.0)];
            canvas.fill(track, LINE, here, |x, y| overlay::rounded(x, y, track, 0.0));
            let done = [left, track[1], left + (right - left) * progress * here, track[3]];
            canvas.fill(done, overlay::ACCENT, here, |x, y| overlay::rounded(x, y, done, 0.0));
        }
    }
}

/// The timer's knock on the event queue.
struct Tick;

struct Tracker {
    registry: RegistryState,
    output: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: SlotPool,
    fonts: Fonts,
    /// The surface while something is shown, where it is, and whether
    /// the compositor has said it may be drawn.
    layer: Option<(LayerSurface, Place, bool)>,
    shown: Vec<(Card, Option<Picture>)>,
    /// When the cards now showing appeared.
    appeared: Instant,
    scale: i32,
    tick: bool,
}

impl Tracker {
    /// Show these cards at this place; none hides the surface.
    fn set(&mut self, place: Place, cards: Vec<Card>, qh: &QueueHandle<Self>) -> Result<(), String> {
        let same_cards = cards.iter().eq(self.shown.iter().map(|(card, _)| card));
        let same_shape = self.layer.as_ref().is_some_and(|(_, at, _)| *at == place) && cards.len() == self.shown.len();
        if same_cards && (same_shape || cards.is_empty()) {
            return Ok(());
        }
        self.shown = cards
            .into_iter()
            .map(|card| {
                let picture = card.icon.as_deref().and_then(overlay::load_icon);
                (card, picture)
            })
            .collect();
        if self.shown.is_empty() {
            self.layer = None;
            return Ok(());
        }
        if same_shape {
            self.draw(qh);
            return Ok(());
        }
        self.appeared = Instant::now();
        // A new surface for a new place or size; the old one goes away.
        self.layer = None;
        let surface = self.compositor.create_surface(qh);
        // Clicks and keys go straight through to the game.
        let nothing = Region::new(&self.compositor).map_err(|e| e.to_string())?;
        surface.set_input_region(Some(nothing.wl_region()));
        let layer = self.layer_shell.create_layer_surface(qh, surface, Layer::Overlay, Some("steam-optimizer-pins"), None);
        let (width, height) = size(self.shown.len());
        layer.set_anchor(anchor(place));
        layer.set_margin(MARGIN, MARGIN, MARGIN, MARGIN);
        layer.set_size(width, height);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        self.layer = Some((layer, place, false));
        Ok(())
    }

    fn draw(&mut self, qh: &QueueHandle<Self>) {
        let Some((layer, _, true)) = &self.layer else { return };
        let age = self.appeared.elapsed().as_secs_f32();
        let scale = self.scale.max(1);
        let (width, height) = size(self.shown.len());
        let (width, height) = (width as i32 * scale, height as i32 * scale);
        let Ok((buffer, pixels)) = self.pool.create_buffer(width, height, width * 4, wl_shm::Format::Argb8888) else {
            return;
        };
        let mut canvas = Canvas { pixels, width: width as usize, height: height as usize };
        draw(&mut canvas, &self.fonts, &self.shown, scale as f32, age);
        let surface = layer.wl_surface();
        surface.set_buffer_scale(scale);
        surface.damage_buffer(0, 0, width, height);
        // Keep drawing until every card is in.
        if age < settled(self.shown.len()) {
            surface.frame(qh, surface.clone());
        }
        if buffer.attach_to(surface).is_ok() {
            layer.commit();
        }
    }
}

impl Dispatch<wl_callback::WlCallback, Tick> for Tracker {
    fn event(state: &mut Self, _: &wl_callback::WlCallback, _: wl_callback::Event, _: &Tick, _: &Connection, _: &QueueHandle<Self>) {
        state.tick = true;
    }
}

impl CompositorHandler for Tracker {
    fn scale_factor_changed(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &wl_surface::WlSurface, factor: i32) {
        if self.scale != factor {
            self.scale = factor;
            self.draw(qh);
        }
    }

    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}

    fn frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.draw(qh);
    }

    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}

    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Tracker {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Tracker {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        // The screen went away; the next look sets it up again.
        self.layer = None;
        self.shown.clear();
    }

    fn configure(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &LayerSurface, _: LayerSurfaceConfigure, _: u32) {
        if let Some((_, _, ready)) = &mut self.layer {
            if !*ready {
                // The cards come in from the moment they can be seen.
                self.appeared = Instant::now();
            }
            *ready = true;
        }
        self.draw(qh);
    }
}

impl ShmHandler for Tracker {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Tracker {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}

delegate_compositor!(Tracker);
delegate_output!(Tracker);
delegate_shm!(Tracker);
delegate_layer!(Tracker);
delegate_registry!(Tracker);

/// Run until the app that started this (`parent`, a process id) is gone.
/// With `preview`, show that game's pins now, for a few seconds, and stop.
pub fn run(parent: Option<u32>, preview: Option<u32>) -> Result<(), String> {
    let library = steam::scan();
    // Which account's stats to read, per Steam install.
    let account = |game: &steam::Game| {
        steam::config::accounts(&game.steam_root).into_iter().next().map(|account| account.id)
    };

    let connection = Connection::connect_to_env().map_err(|e| format!("no Wayland session: {e}"))?;
    let (globals, mut queue) = registry_queue_init(&connection).map_err(|e| e.to_string())?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).map_err(|e| e.to_string())?;
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|e| format!("no layer shell: {e}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| e.to_string())?;
    let (width, height) = size(MAX_SHOWN);
    let pool = SlotPool::new((width * height * 4) as usize, &shm).map_err(|e| e.to_string())?;
    let mut tracker = Tracker {
        registry: RegistryState::new(&globals),
        output: OutputState::new(&globals, &qh),
        compositor,
        layer_shell,
        shm,
        pool,
        fonts: Fonts::load()?,
        layer: None,
        shown: Vec::new(),
        appeared: Instant::now(),
        scale: 1,
        tick: true,
    };

    // A timer thread knocks on the event queue so the loop below wakes
    // even when the compositor has nothing to say.
    let display = connection.display();
    let (knock, knocker) = (qh.clone(), connection.clone());
    std::thread::spawn(move || loop {
        std::thread::sleep(EVERY);
        display.sync(&knock, Tick);
        if knocker.flush().is_err() {
            return;
        }
    });

    let started = Instant::now();
    loop {
        if std::mem::take(&mut tracker.tick) {
            if parent.is_some_and(|pid| !std::path::Path::new(&format!("/proc/{pid}")).exists()) {
                return Ok(());
            }
            if preview.is_some() && started.elapsed() >= PREVIEW {
                return Ok(());
            }
            let saved = settings::load();
            // A preview shows even while the tracker is switched off.
            let place = match (saved.pin_place, preview) {
                (Place::Off, Some(_)) => Place::TopRight,
                (place, _) => place,
            };
            let mut found = Vec::new();
            if place != Place::Off {
                let running = match preview {
                    Some(appid) => std::iter::once(appid).collect(),
                    None => steam::config::running_games(),
                };
                for game in library.games.iter().filter(|game| running.contains(&game.appid)) {
                    let Some(pinned) = saved.pins.get(&game.appid) else { continue };
                    let Some(list) = achievements::load(&game.steam_root, account(game).as_deref(), game.appid) else {
                        continue;
                    };
                    found = cards(game.appid, &list.items, pinned);
                    if !found.is_empty() {
                        break;
                    }
                }
            }
            tracker.set(place, found, &qh)?;
        }
        queue.blocking_dispatch(&mut tracker).map_err(|e| e.to_string())?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, unlocked: bool, progress: Option<(f64, f64)>) -> Achievement {
        Achievement {
            id: id.into(),
            name: format!("Name {id}"),
            description: "Do the thing".into(),
            hidden: false,
            icon: String::new(),
            icon_gray: String::new(),
            unlocked_at: unlocked.then_some(1),
            progress,
            global_percent: None,
        }
    }

    #[test]
    fn shows_up_to_three_pins_still_to_earn() {
        let items = [
            item("A", false, None),
            item("B", true, None),
            item("C", false, Some((12.0, 50.0))),
            item("D", false, None),
            item("E", false, None),
            item("F", false, None),
        ];
        let pinned = ["A", "B", "C", "E", "F"].iter().map(|id| (*id).to_owned()).collect();
        let cards = cards(1, &items, &pinned);
        let names: Vec<&str> = cards.iter().map(|card| card.name.as_str()).collect();
        assert_eq!(names, ["Name A", "Name C", "Name E"], "earned and unpinned ones are left out");
        assert_eq!(cards[1].detail, "12 / 50 · Do the thing");
        assert_eq!(cards[1].progress, Some(0.24));
        assert_eq!(cards[0].progress, None);
    }

    #[test]
    fn draws_every_count_inside_its_surface() {
        let fonts = Fonts::load().expect("fonts");
        for count in 1..=MAX_SHOWN {
            let shown: Vec<(Card, Option<Picture>)> = (0..count)
                .map(|n| {
                    let card = Card {
                        name: "A long achievement name that cannot possibly fit on the card".into(),
                        detail: "And a long description of what has to be done to earn it".into(),
                        progress: Some(0.5),
                        icon: None,
                    };
                    (card, (n == 0).then(|| (vec![[255, 0, 0, 255]; 16], 4)))
                })
                .collect();
            for scale in [1usize, 2] {
                let (width, height) = size(count);
                let (width, height) = (width as usize * scale, height as usize * scale);
                let mut pixels = vec![0u8; width * height * 4];
                for age in [0.0, 0.1, 0.3, settled(count)] {
                    draw(&mut Canvas { pixels: &mut pixels, width, height }, &fonts, &shown, scale as f32, age);
                }
                let alpha = |x: usize, y: usize| pixels[(y * width + x) * 4 + 3];
                assert!(alpha(width / 2, height - 20 * scale) > 200, "the last card is drawn");
                assert_eq!(alpha(0, 0), 0);
            }
        }
    }

    #[test]
    fn every_place_has_its_own_anchor() {
        assert_eq!(anchor(Place::Bottom), Anchor::BOTTOM);
        assert_eq!(anchor(Place::TopLeft), Anchor::TOP | Anchor::LEFT);
        assert_eq!(size(3), (338, 222));
    }
}
