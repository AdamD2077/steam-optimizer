//! The pop-up for a newly earned achievement.
//!
//! A worker watches Steam's own stats files. When one changes and holds
//! an achievement that was locked before, it tells the desktop (so the
//! news shows over a running game) and the window, which plays the
//! pop-up: a badge drops in, opens into a bar with the name, and closes.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::Weak;
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Align2, Color32, CornerRadius, Pos2, Rect, Stroke, StrokeKind};

use super::{theme, App};
use crate::net::Job;
use crate::steam::achievements::{self, Achievements};

/// How often the stats files are looked at.
const EVERY: Duration = Duration::from_secs(4);
/// No more than this many wait their turn; older news is dropped.
const MAX_WAITING: usize = 6;

const HEIGHT: f32 = 76.0;
const WIDTH: f32 = 460.0;
/// Seconds: the badge arrives, the bar opens, it stays, it closes, it leaves.
const ARRIVE: f32 = 0.30;
const OPEN: f32 = 0.45;
const STAY: f32 = 5.0;
const CLOSE: f32 = 0.35;
const LEAVE: f32 = 0.25;

/// A game to watch.
pub struct Watched {
    pub appid: u32,
    pub name: String,
    pub steam_root: PathBuf,
    pub account: Option<String>,
}

/// A game's stats changed: its list now, and what is newly earned.
pub struct Change {
    pub appid: u32,
    pub list: Achievements,
    pub earned: Vec<String>,
    /// The pop-ups already played over the screen, so the window need
    /// not play them again.
    pub played: bool,
}

/// One pop-up, waiting or showing.
pub struct Unlock {
    appid: u32,
    name: String,
    detail: String,
    icon: String,
    /// When it was first drawn.
    shown: Option<Instant>,
}

impl Unlock {
    /// A pop-up for any earned achievement, to see how it looks.
    pub fn sample(app: &App) -> Option<Self> {
        app.library.games.iter().find_map(|game| {
            let list = app.info.get(&game.appid)?.achievements.as_ref()?;
            let item = list.items.iter().find(|item| item.unlocked())?;
            Some(Self::new(game.appid, &game.name, item))
        })
    }

    pub fn new(appid: u32, game: &str, item: &achievements::Achievement) -> Self {
        Self { appid, name: item.name.clone(), detail: detail(game, item), icon: item.icon.clone(), shown: None }
    }

    /// Play it over the whole screen in the background; if that cannot
    /// be done here, queue it for the window instead.
    pub fn play(self, app: &mut App) {
        let (tx, rx) = mpsc::channel();
        let (appid, name, detail, icon) = (self.appid, self.name.clone(), self.detail.clone(), self.icon.clone());
        std::thread::spawn(move || {
            let _ = tx.send(overlay(appid, &name, &detail, &icon));
        });
        app.unlock_tries.push((rx, self));
    }
}

/// The small print: the game, and how rare the achievement is.
fn detail(game: &str, item: &achievements::Achievement) -> String {
    match item.global_percent {
        Some(percent) => format!("{game} · {percent:.1}% of players"),
        None => game.to_owned(),
    }
}

/// Play the pop-up on the compositor's overlay layer, above any game.
/// Waits until it has played. False where that is not possible.
fn overlay(appid: u32, name: &str, detail: &str, icon: &str) -> bool {
    let Ok(program) = std::env::current_exe() else { return false };
    let mut command = Command::new(program);
    command.arg("--unlock-overlay").arg(name).arg(detail);
    if let Some(picture) = crate::net::icon_file(appid, icon) {
        command.arg(picture);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn earned_ids(list: &Achievements) -> BTreeSet<String> {
    list.items.iter().filter(|item| item.unlocked()).map(|item| item.id.clone()).collect()
}

/// Tell the desktop, so the news shows while a game is in front.
fn notify(game: &str, name: &str) {
    let _ = Command::new("notify-send")
        .args(["--app-name", "Steam Optimizer", "--icon", "steam-optimizer", "--expire-time", "6000", "--"])
        .arg("Achievement unlocked")
        .arg(format!("{name}\n{game}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|mut child| child.wait());
}

/// Watch the games' stats files until `alive` is dropped.
pub fn watch(games: Vec<Watched>, alive: Weak<()>, ctx: egui::Context) -> Receiver<Change> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let modified = |game: &Watched| -> Option<SystemTime> {
            let account = game.account.as_deref()?;
            let file = game.steam_root.join(format!("appcache/stats/UserGameStats_{account}_{}.bin", game.appid));
            std::fs::metadata(file).and_then(|meta| meta.modified()).ok()
        };
        let load = |game: &Watched| achievements::load(&game.steam_root, game.account.as_deref(), game.appid);
        // Per game: when its file last changed, and what was earned then.
        let mut seen: HashMap<u32, (Option<SystemTime>, BTreeSet<String>)> = games
            .iter()
            .map(|game| (game.appid, (modified(game), load(game).as_ref().map(earned_ids).unwrap_or_default())))
            .collect();
        while alive.upgrade().is_some() {
            std::thread::sleep(EVERY);
            for game in &games {
                let now = modified(game);
                let Some((then, had)) = seen.get_mut(&game.appid) else { continue };
                if now == *then {
                    continue;
                }
                *then = now;
                // Steam may be half-way through writing: skip, and look
                // again when the file changes next.
                let Some(list) = load(game) else { continue };
                let have = earned_ids(&list);
                let earned: Vec<String> = have.difference(had).cloned().collect();
                *had = have;
                if earned.is_empty() {
                    continue;
                }
                // Over the game if the desktop allows it, one after another;
                // otherwise a plain notification, and the window's own pop-up.
                let mut played = true;
                for item in list.items.iter().filter(|item| earned.contains(&item.id)) {
                    if !overlay(game.appid, &item.name, &detail(&game.name, item), &item.icon) {
                        played = false;
                        notify(&game.name, &item.name);
                    }
                }
                if tx.send(Change { appid: game.appid, list, earned, played }).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        }
    });
    rx
}

/// Take in a change: refresh the game's list and queue the pop-ups.
pub fn take(app: &mut App, change: Change) {
    let game = app.find_game(change.appid).map(|game| game.name.clone()).unwrap_or_default();
    let mut list = change.list;
    if let Some(info) = app.info.get_mut(&change.appid) {
        // Keep the rarity that was already fetched.
        if let Some(old) = &info.achievements {
            for item in &mut list.items {
                if item.global_percent.is_none() {
                    item.global_percent = old.items.iter().find(|o| o.id == item.id).and_then(|o| o.global_percent);
                }
            }
        }
        for item in list.items.iter().filter(|item| !change.played && change.earned.contains(&item.id)) {
            app.unlocks.push_back(Unlock::new(change.appid, &game, item));
        }
        info.achievements = Some(list);
    }
    while app.unlocks.len() > MAX_WAITING {
        app.unlocks.pop_front();
    }
}

/// Ease out: fast, then settling.
fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// Draw the pop-up at the front of the queue over everything else.
pub fn show(app: &mut App, ctx: &egui::Context) {
    // Previews that could not play over the screen play in the window.
    let mut waiting = Vec::new();
    for (rx, unlock) in std::mem::take(&mut app.unlock_tries) {
        match rx.try_recv() {
            Ok(true) => {}
            Ok(false) | Err(mpsc::TryRecvError::Disconnected) => app.unlocks.push_back(unlock),
            Err(mpsc::TryRecvError::Empty) => waiting.push((rx, unlock)),
        }
    }
    if !waiting.is_empty() {
        ctx.request_repaint_after(Duration::from_millis(200));
    }
    app.unlock_tries = waiting;

    let queue: &mut VecDeque<Unlock> = &mut app.unlocks;
    let Some(unlock) = queue.front_mut() else { return };
    let t = unlock.shown.get_or_insert_with(Instant::now).elapsed().as_secs_f32();
    let end = ARRIVE + OPEN + STAY + CLOSE + LEAVE;
    if t >= end {
        queue.pop_front();
        ctx.request_repaint();
        return;
    }
    ctx.request_repaint();

    // 0..1 for the badge being there, and for the bar being open.
    let there = if t < ARRIVE { ease(t / ARRIVE) } else { 1.0 - ease((t - (end - LEAVE)) / LEAVE) };
    let open = if t < ARRIVE + OPEN + STAY {
        ease((t - ARRIVE) / OPEN)
    } else {
        1.0 - ease((t - ARRIVE - OPEN - STAY) / CLOSE)
    };

    let screen = ctx.content_rect();
    let width = HEIGHT + (WIDTH.min(screen.width() - 32.0) - HEIGHT) * open;
    // It drops in from just above its resting place.
    let center = Pos2::new(screen.center().x, screen.bottom() - 64.0 - HEIGHT / 2.0 + (1.0 - there) * 24.0);
    let bar = Rect::from_center_size(center, egui::vec2(width, HEIGHT));
    let fade = |color: Color32| color.gamma_multiply(there);

    let key = (unlock.appid, unlock.icon.clone());
    let icon = app.icons.get(&key).cloned();
    if icon.is_none() && !unlock.icon.is_empty() {
        app.fetcher.request(Job::Icon { appid: key.0, name: key.1 });
    }

    egui::Area::new(egui::Id::unique("unlock"))
        .order(egui::Order::Foreground)
        .interactable(false)
        .fixed_pos(bar.min)
        .show(ctx, |ui| {
            let painter = ui.painter();
            let round = CornerRadius::same((HEIGHT / 2.0) as u8);
            // A soft glow, then the bar.
            painter.rect_filled(bar.expand(6.0), CornerRadius::same(44), fade(theme::ACCENT).gamma_multiply(0.10));
            painter.rect_filled(bar, round, fade(theme::RAISED));
            painter.rect_stroke(bar, round, Stroke::new(1.5, fade(theme::ACCENT)), StrokeKind::Inside);

            // The badge: the achievement's picture in a ring.
            let badge = Pos2::new(bar.left() + HEIGHT / 2.0, bar.center().y);
            let radius = (HEIGHT / 2.0 - 9.0) * (0.6 + 0.4 * there);
            painter.circle_filled(badge, radius + 3.0, fade(theme::ACCENT));
            let picture = Rect::from_center_size(badge, egui::vec2(radius * 2.0, radius * 2.0));
            match &icon {
                Some(path) => {
                    egui::Image::from_uri(format!("file://{}", path.display()))
                        .corner_radius(CornerRadius::same(radius as u8))
                        .tint(Color32::WHITE.gamma_multiply(there))
                        .show_loading_spinner(false)
                        .paint_at(ui, picture);
                }
                None => {
                    painter.circle_filled(badge, radius, fade(theme::ON_ACCENT));
                    painter.text(badge, Align2::CENTER_CENTER, "★", theme::title_font(24.0), fade(theme::ACCENT_LIGHT));
                }
            }

            // The words, shown through the part of the bar that is open.
            let words = Rect::from_min_max(Pos2::new(bar.left() + HEIGHT, bar.top()), Pos2::new(bar.right() - 22.0, bar.bottom()));
            if words.width() > 8.0 {
                let painter = painter.with_clip_rect(words);
                let ink = |color: Color32| fade(color).gamma_multiply(open);
                let left = words.left() + 4.0;
                let room = WIDTH - HEIGHT - 30.0;
                painter.text(
                    Pos2::new(left, bar.top() + 13.0),
                    Align2::LEFT_TOP,
                    "ACHIEVEMENT UNLOCKED",
                    theme::mono(11.0),
                    ink(theme::ACCENT_LIGHT),
                );
                let line = |text: &str, font, color| {
                    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
                    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
                    painter.layout_job(job)
                };
                let name = line(&unlock.name, theme::semibold(17.0), ink(theme::TEXT));
                painter.galley(Pos2::new(left, bar.top() + 27.0), name, Color32::PLACEHOLDER);
                let detail = line(&unlock.detail, theme::body(12.5), ink(theme::MUTED));
                painter.galley(Pos2::new(left, bar.top() + 50.0), detail, Color32::PLACEHOLDER);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eases_between_the_ends() {
        assert_eq!(ease(-1.0), 0.0);
        assert_eq!(ease(0.0), 0.0);
        assert_eq!(ease(2.0), 1.0);
        assert!(ease(0.5) > 0.5, "fast at first");
    }
}
