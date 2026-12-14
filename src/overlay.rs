//! The achievement pop-up as a Wayland overlay: a small surface on the
//! compositor's top-most layer, so it shows over a fullscreen game.
//!
//! It runs as its own short process (`--unlock-overlay`), draws itself
//! in memory, takes no input, and quits when the animation is over.

use std::path::Path;
use std::time::Instant;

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
use wayland_client::protocol::{wl_output, wl_shm, wl_surface};
use wayland_client::{Connection, QueueHandle};

/// The surface, in logical pixels: the bar plus room for its glow and
/// for dropping in.
const WIDTH: u32 = 492;
const HEIGHT: u32 = 124;
const BAR_WIDTH: f32 = 460.0;
const BAR_HEIGHT: f32 = 76.0;
/// Distance from the bottom of the screen.
const MARGIN: i32 = 40;

/// Seconds: the badge arrives, the bar opens, it stays, it closes, it leaves.
const ARRIVE: f32 = 0.30;
const OPEN: f32 = 0.45;
const STAY: f32 = 5.0;
const CLOSE: f32 = 0.35;
const LEAVE: f32 = 0.25;
const END: f32 = ARRIVE + OPEN + STAY + CLOSE + LEAVE;

pub(crate) const RAISED: [f32; 3] = [34.0, 34.0, 43.0];
pub(crate) const ACCENT: [f32; 3] = [167.0, 139.0, 250.0];
pub(crate) const ACCENT_LIGHT: [f32; 3] = [196.0, 181.0, 253.0];
pub(crate) const ON_ACCENT: [f32; 3] = [21.0, 11.0, 51.0];
pub(crate) const TEXT: [f32; 3] = [244.0, 244.0, 247.0];
pub(crate) const MUTED: [f32; 3] = [166.0, 166.0, 181.0];

/// Ease out: fast, then settling.
fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// How much the badge is there, and how far the bar is open, at `t`
/// seconds: both 0 to 1.
fn stage(t: f32) -> (f32, f32) {
    let there = if t < ARRIVE { ease(t / ARRIVE) } else { 1.0 - ease((t - (END - LEAVE)) / LEAVE) };
    let open = if t < ARRIVE + OPEN + STAY {
        ease((t - ARRIVE) / OPEN)
    } else {
        1.0 - ease((t - ARRIVE - OPEN - STAY) / CLOSE)
    };
    (there, open)
}

/// A picture being drawn: straight-alpha colours go in, premultiplied
/// pixels in the byte order Wayland's ARGB8888 wants come out.
pub(crate) struct Canvas<'a> {
    pub pixels: &'a mut [u8],
    pub width: usize,
    pub height: usize,
}

impl Canvas<'_> {
    pub fn blend(&mut self, x: usize, y: usize, color: [f32; 3], alpha: f32) {
        if x >= self.width || y >= self.height || alpha <= 0.0 {
            return;
        }
        let alpha = alpha.min(1.0);
        let at = (y * self.width + x) * 4;
        let Some(pixel) = self.pixels.get_mut(at..at + 4) else { return };
        // Bytes are blue, green, red, alpha.
        for (slot, channel) in pixel.iter_mut().zip([color[2], color[1], color[0], 255.0]) {
            *slot = (channel * alpha + f32::from(*slot) * (1.0 - alpha)).round().clamp(0.0, 255.0) as u8;
        }
    }

    /// Fill wherever `coverage` (0 to 1 for a pixel's centre) says so,
    /// inside the given box.
    pub fn fill(&mut self, area: [f32; 4], color: [f32; 3], alpha: f32, coverage: impl Fn(f32, f32) -> f32) {
        let [left, top, right, bottom] = area;
        for y in top.floor().max(0.0) as usize..(bottom.ceil().max(0.0) as usize).min(self.height) {
            for x in left.floor().max(0.0) as usize..(right.ceil().max(0.0) as usize).min(self.width) {
                let cover = coverage(x as f32 + 0.5, y as f32 + 0.5);
                self.blend(x, y, color, cover * alpha);
            }
        }
    }
}

/// How much of the pixel at (x, y) a rounded box covers.
pub(crate) fn rounded(x: f32, y: f32, area: [f32; 4], radius: f32) -> f32 {
    let [left, top, right, bottom] = area;
    let (half_w, half_h) = ((right - left) / 2.0, (bottom - top) / 2.0);
    let radius = radius.min(half_w).min(half_h);
    let dx = ((x - (left + half_w)).abs() - (half_w - radius)).max(0.0);
    let dy = ((y - (top + half_h)).abs() - (half_h - radius)).max(0.0);
    let inside = ((x - (left + half_w)).abs() - half_w).max((y - (top + half_h)).abs() - half_h);
    let distance = if dx > 0.0 || dy > 0.0 { (dx * dx + dy * dy).sqrt() - radius } else { inside };
    (0.5 - distance).clamp(0.0, 1.0)
}

fn circle(x: f32, y: f32, center: (f32, f32), radius: f32) -> f32 {
    (0.5 - (((x - center.0).powi(2) + (y - center.1).powi(2)).sqrt() - radius)).clamp(0.0, 1.0)
}

/// The app's fonts, for drawing without the window toolkit.
pub(crate) struct Fonts {
    pub mono: fontdue::Font,
    pub semibold: fontdue::Font,
    pub regular: fontdue::Font,
}

impl Fonts {
    pub fn load() -> Result<Self, String> {
        let font =
            |bytes: &[u8]| fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).map_err(str::to_owned);
        Ok(Self {
            mono: font(include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf"))?,
            semibold: font(include_bytes!("../assets/fonts/Inter-SemiBold.otf"))?,
            regular: font(include_bytes!("../assets/fonts/Inter-Regular.otf"))?,
        })
    }
}

/// What the pop-up says, and the fonts to say it in.
pub(crate) struct Content {
    name: String,
    detail: String,
    /// The achievement's picture, square, and its side in pixels.
    icon: Option<(Vec<[u8; 4]>, usize)>,
    fonts: Fonts,
}

impl Content {
    /// Draw one line, cut short with "…" where it would pass `right`.
    /// `clip_right` hides whatever the opening bar has not reached yet.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn line(
        canvas: &mut Canvas,
        font: &fontdue::Font,
        text: &str,
        size: f32,
        (left, baseline): (f32, f32),
        right: f32,
        clip_right: f32,
        color: [f32; 3],
        alpha: f32,
    ) {
        let width = |text: &str| text.chars().map(|c| font.metrics(c, size).advance_width).sum::<f32>();
        let mut shown: String = text.chars().filter(|c| !c.is_control()).collect();
        if left + width(&shown) > right {
            while !shown.is_empty() && left + width(&shown) + width("…") > right {
                shown.pop();
            }
            shown = format!("{}…", shown.trim_end());
        }
        let mut pen = left;
        for character in shown.chars() {
            let (metrics, bitmap) = font.rasterize(character, size);
            let x0 = (pen + metrics.xmin as f32).round() as i64;
            let y0 = (baseline - metrics.height as f32 - metrics.ymin as f32).round() as i64;
            for row in 0..metrics.height {
                for column in 0..metrics.width {
                    let (x, y) = (x0 + column as i64, y0 + row as i64);
                    if x < 0 || y < 0 || x as f32 >= clip_right {
                        continue;
                    }
                    let cover = f32::from(bitmap[row * metrics.width + column]) / 255.0;
                    canvas.blend(x as usize, y as usize, color, cover * alpha);
                }
            }
            pen += metrics.advance_width;
        }
    }

    /// Draw the pop-up as it looks `t` seconds in, at `scale` pixels per
    /// logical pixel.
    fn draw(&self, canvas: &mut Canvas, t: f32, scale: f32) {
        canvas.pixels.fill(0);
        let (there, open) = stage(t);
        if there <= 0.0 {
            return;
        }
        let px = |value: f32| value * scale;
        let width = BAR_HEIGHT + (BAR_WIDTH - BAR_HEIGHT) * open;
        let center_x = WIDTH as f32 / 2.0;
        // It drops in from just above its resting place.
        let top = HEIGHT as f32 - BAR_HEIGHT - 10.0 - (1.0 - there) * 24.0;
        let bar = [px(center_x - width / 2.0), px(top), px(center_x + width / 2.0), px(top + BAR_HEIGHT)];
        let radius = px(BAR_HEIGHT / 2.0);
        let grow = |area: [f32; 4], by: f32| [area[0] - by, area[1] - by, area[2] + by, area[3] + by];

        let glow = grow(bar, px(6.0));
        canvas.fill(glow, ACCENT, 0.12 * there, |x, y| rounded(x, y, glow, radius + px(6.0)));
        canvas.fill(bar, RAISED, there, |x, y| rounded(x, y, bar, radius));
        let inner = grow(bar, -px(1.5));
        canvas.fill(bar, ACCENT, there, |x, y| {
            rounded(x, y, bar, radius) - rounded(x, y, inner, radius - px(1.5))
        });

        // The badge: the achievement's picture in a ring.
        let badge = (bar[0] + radius, (bar[1] + bar[3]) / 2.0);
        let size = px((BAR_HEIGHT / 2.0 - 9.0) * (0.6 + 0.4 * there));
        let ring = size + px(3.0);
        let around = |r: f32| [badge.0 - r - 1.0, badge.1 - r - 1.0, badge.0 + r + 1.0, badge.1 + r + 1.0];
        canvas.fill(around(ring), ACCENT, there, |x, y| circle(x, y, badge, ring));
        match &self.icon {
            Some((pixels, side)) => {
                let area = around(size);
                for y in area[1].max(0.0) as usize..(area[3].max(0.0) as usize).min(canvas.height) {
                    for x in area[0].max(0.0) as usize..(area[2].max(0.0) as usize).min(canvas.width) {
                        let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                        let cover = circle(fx, fy, badge, size);
                        if cover <= 0.0 {
                            continue;
                        }
                        // Nearest pixel of the picture under this one.
                        let u = (((fx - (badge.0 - size)) / (size * 2.0)) * *side as f32) as usize;
                        let v = (((fy - (badge.1 - size)) / (size * 2.0)) * *side as f32) as usize;
                        let [r, g, b, a] = pixels[v.min(side - 1) * side + u.min(side - 1)];
                        let color = [f32::from(r), f32::from(g), f32::from(b)];
                        canvas.blend(x, y, color, cover * there * f32::from(a) / 255.0);
                    }
                }
            }
            None => canvas.fill(around(size), ON_ACCENT, there, |x, y| circle(x, y, badge, size)),
        }

        // The words, shown through the part of the bar that is open.
        let ink = there * open;
        let left = bar[0] + px(BAR_HEIGHT + 4.0);
        let clip = bar[2] - px(22.0);
        if ink > 0.0 && clip > left {
            let right = left + px(BAR_WIDTH - BAR_HEIGHT - 30.0);
            let line = |canvas: &mut Canvas, font, text: &str, size: f32, down: f32, color| {
                Self::line(canvas, font, text, px(size), (left, bar[1] + px(down)), right, clip, color, ink);
            };
            line(canvas, &self.fonts.mono, "ACHIEVEMENT UNLOCKED", 11.0, 24.0, ACCENT_LIGHT);
            line(canvas, &self.fonts.semibold, &self.name, 17.0, 45.0, TEXT);
            line(canvas, &self.fonts.regular, &self.detail, 12.5, 63.0, MUTED);
        }
    }
}

struct Overlay {
    registry: RegistryState,
    output: OutputState,
    shm: Shm,
    pool: SlotPool,
    layer: LayerSurface,
    content: Content,
    scale: i32,
    /// When the first frame was drawn.
    started: Option<Instant>,
    done: bool,
}

impl Overlay {
    fn draw(&mut self, qh: &QueueHandle<Self>) {
        let t = self.started.get_or_insert_with(Instant::now).elapsed().as_secs_f32();
        if t >= END {
            self.done = true;
            return;
        }
        let scale = self.scale.max(1);
        let (width, height) = (WIDTH as i32 * scale, HEIGHT as i32 * scale);
        let Ok((buffer, pixels)) = self.pool.create_buffer(width, height, width * 4, wl_shm::Format::Argb8888) else {
            self.done = true;
            return;
        };
        let mut canvas = Canvas { pixels, width: width as usize, height: height as usize };
        self.content.draw(&mut canvas, t, scale as f32);
        let surface = self.layer.wl_surface();
        surface.set_buffer_scale(scale);
        surface.damage_buffer(0, 0, width, height);
        surface.frame(qh, surface.clone());
        if buffer.attach_to(surface).is_err() {
            self.done = true;
            return;
        }
        self.layer.commit();
    }
}

impl CompositorHandler for Overlay {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, factor: i32) {
        self.scale = factor;
    }

    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}

    fn frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.draw(qh);
    }

    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}

    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Overlay {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Overlay {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.done = true;
    }

    fn configure(&mut self, _: &Connection, qh: &QueueHandle<Self>, _: &LayerSurface, _: LayerSurfaceConfigure, _: u32) {
        // The first configure starts the animation; frames carry it on.
        if self.started.is_none() {
            self.draw(qh);
        }
    }
}

impl ShmHandler for Overlay {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Overlay {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}

delegate_compositor!(Overlay);
delegate_output!(Overlay);
delegate_shm!(Overlay);
delegate_layer!(Overlay);
delegate_registry!(Overlay);

/// The picture as square RGBA, or `None` if it cannot be read.
pub(crate) fn load_icon(path: &Path) -> Option<(Vec<[u8; 4]>, usize)> {
    // Achievement pictures are small; refuse anything that is not.
    if std::fs::metadata(path).ok()?.len() > 2 * 1024 * 1024 {
        return None;
    }
    let picture = image::open(path).ok()?.resize_exact(128, 128, image::imageops::FilterType::Triangle).to_rgba8();
    Some((picture.pixels().map(|pixel| pixel.0).collect(), 128))
}

/// Show the pop-up over everything and return when it has played. Fails
/// where there is no Wayland compositor with layer-shell support.
pub fn run(name: &str, detail: &str, icon: Option<&Path>) -> Result<(), String> {
    let content = Content {
        name: name.to_owned(),
        detail: detail.to_owned(),
        icon: icon.and_then(load_icon),
        fonts: Fonts::load()?,
    };

    let connection = Connection::connect_to_env().map_err(|e| format!("no Wayland session: {e}"))?;
    let (globals, mut queue) = registry_queue_init(&connection).map_err(|e| e.to_string())?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).map_err(|e| e.to_string())?;
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|e| format!("no layer shell: {e}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| e.to_string())?;

    let surface = compositor.create_surface(&qh);
    // Clicks and keys go straight through to whatever is underneath.
    let nothing = Region::new(&compositor).map_err(|e| e.to_string())?;
    surface.set_input_region(Some(nothing.wl_region()));
    let layer = layer_shell.create_layer_surface(&qh, surface, Layer::Overlay, Some("steam-optimizer-unlock"), None);
    layer.set_anchor(Anchor::BOTTOM);
    layer.set_margin(0, 0, MARGIN, 0);
    layer.set_size(WIDTH, HEIGHT);
    layer.set_exclusive_zone(-1);
    layer.set_keyboard_interactivity(KeyboardInteractivity::None);
    layer.commit();

    let pool = SlotPool::new((WIDTH * HEIGHT * 4) as usize, &shm).map_err(|e| e.to_string())?;
    let mut overlay = Overlay {
        registry: RegistryState::new(&globals),
        output: OutputState::new(&globals, &qh),
        shm,
        pool,
        layer,
        content,
        scale: 1,
        started: None,
        done: false,
    };
    let opened = Instant::now();
    while !overlay.done {
        queue.blocking_dispatch(&mut overlay).map_err(|e| e.to_string())?;
        // A surface that is never shown gets no frames; do not wait forever.
        if overlay.started.is_none() && opened.elapsed().as_secs() > 10 {
            return Err("the compositor never showed the pop-up".to_owned());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plays_in_order() {
        assert_eq!(stage(0.0), (0.0, 0.0));
        let (there, open) = stage(ARRIVE + OPEN + 1.0);
        assert_eq!((there, open), (1.0, 1.0));
        let (there, open) = stage(END - LEAVE);
        assert!(there > 0.99 && open < 0.01, "closed before it leaves");
        assert!(stage(END).0 < 0.01);
    }

    #[test]
    fn shapes_cover_their_inside_only() {
        let area = [10.0, 10.0, 110.0, 50.0];
        assert_eq!(rounded(60.0, 30.0, area, 20.0), 1.0);
        assert_eq!(rounded(5.0, 30.0, area, 20.0), 0.0);
        assert_eq!(rounded(10.5, 10.5, area, 20.0), 0.0, "the corner is cut");
        assert_eq!(circle(5.0, 5.0, (5.0, 5.0), 3.0), 1.0);
        assert_eq!(circle(20.0, 5.0, (5.0, 5.0), 3.0), 0.0);
    }

    #[test]
    fn draws_inside_its_surface() {
        let content = Content {
            name: "A very long achievement name that will not fit in the bar at all, not even nearly".into(),
            detail: "Game · 12.5% of players".into(),
            icon: Some((vec![[255, 0, 0, 255]; 16], 4)),
            fonts: Fonts::load().expect("fonts"),
        };
        for scale in [1usize, 2] {
            let (width, height) = (WIDTH as usize * scale, HEIGHT as usize * scale);
            let mut pixels = vec![0u8; width * height * 4];
            for t in [0.0, 0.1, 0.5, 2.0, END - 0.3, END - 0.1] {
                let mut canvas = Canvas { pixels: &mut pixels, width, height };
                content.draw(&mut canvas, t, scale as f32);
            }
            let mut canvas = Canvas { pixels: &mut pixels, width, height };
            content.draw(&mut canvas, 2.0, scale as f32);
            // Something is drawn in the middle, nothing in the corner.
            let at = |x: usize, y: usize| pixels[(y * width + x) * 4 + 3];
            assert!(at(width / 2, height - 48 * scale) > 200);
            assert_eq!(at(0, 0), 0);
        }
    }
}
