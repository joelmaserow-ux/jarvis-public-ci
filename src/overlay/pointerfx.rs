//! The visible companion pointer (Joel 18 Dec 2026: "I'd like to see the mouse and everything, where it's
//! clicking, where it's moving"). FOUNDER-RULE Joel 18 Dec 2026: the person always sees where Jarvis moves,
//! clicks and types.
//!
//! The input layer calls `note` for every move, click and key Jarvis sends. The overlay thread drains the
//! queue, keeps a short trail, and paints a ring at the target, the trail and a click pulse on its OWN
//! click-through layer. It is never part of the scene shapes: a scene change bumps `scene_revision`, and
//! that re-broke batched steps before (see the 1.1.3 own_frames fix in control/owner.rs).
//! Painting never slows an action: `note` only pushes onto a small queue.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use tiny_skia::{LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};
use tokio::time::Instant;

use crate::desktop::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fx {
    /// Jarvis moved the pointer here (desktop pixels).
    Move(i32, i32),
    /// Jarvis pressed the left or right button where the pointer is.
    Click,
    /// Jarvis typed a character or pressed a key.
    Key,
}

static QUEUE: Mutex<Vec<Fx>> = Mutex::new(Vec::new());

/// Tell the overlay what Jarvis just did. Cheap and never blocks for long.
pub fn note(fx: Fx) {
    if let Ok(mut q) = QUEUE.lock() {
        if q.len() >= 512 {
            q.drain(..256);
        }
        q.push(fx);
    }
}

pub(super) fn drain() -> Vec<Fx> {
    QUEUE.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default()
}

const TRAIL: Duration = Duration::from_millis(500);
const PULSE: Duration = Duration::from_millis(550);
const KEY_FLASH: Duration = Duration::from_millis(800);
/// The ring stays bright this long after Jarvis's last action, then dims to its resting look.
const LINGER: Duration = Duration::from_millis(1800);
/// Jarvis 1.5.33 (Joel 20 Dec 2026 11:39am: "I want the mouse to always be on screen when Jarvis is open. It kind
/// of reminds me that he's on there"): the ring never disappears while Jarvis runs; idle it rests at this strength.
const REST: f32 = 0.6;
const FADE: Duration = Duration::from_millis(500);
const REPAINT: Duration = Duration::from_millis(25);
const PAD: i32 = 64;

pub(super) struct Fxs {
    pos: Option<(i32, i32)>,
    trail: VecDeque<(i32, i32, Instant)>,
    clicks: Vec<(i32, i32, Instant)>,
    key_at: Option<Instant>,
    last_event: Option<Instant>,
    painted: Option<Instant>,
    pub(super) shown: bool,
}

impl Fxs {
    pub(super) fn new() -> Self {
        Self { pos: None, trail: VecDeque::new(), clicks: Vec::new(), key_at: None, last_event: None, painted: None, shown: false }
    }

    pub(super) fn feed(&mut self, now: Instant, fx: Fx) {
        match fx {
            Fx::Move(x, y) => {
                self.pos = Some((x, y));
                self.trail.push_back((x, y, now));
            }
            Fx::Click => {
                if let Some((x, y)) = self.pos {
                    self.clicks.push((x, y, now));
                    crate::testhook::log_always("fx_click", format!("{x},{y}"));
                }
            }
            Fx::Key => {
                self.key_at = Some(now);
                crate::testhook::log_always("fx_key", "typed");
            }
        }
        self.last_event = Some(now);
        self.expire(now);
    }

    fn expire(&mut self, now: Instant) {
        while self.trail.front().is_some_and(|t| now.saturating_duration_since(t.2) > TRAIL) {
            self.trail.pop_front();
        }
        self.clicks.retain(|c| now.saturating_duration_since(c.2) < PULSE);
        if self.key_at.is_some_and(|k| now.saturating_duration_since(k) > KEY_FLASH) {
            self.key_at = None;
        }
    }

    /// The ring is on screen whenever Jarvis knows where its pointer is (it never times out).
    pub(super) fn active(&self, _now: Instant) -> bool {
        self.pos.is_some()
    }

    /// Bright and animating (just acted) rather than resting.
    fn lively(&self, now: Instant) -> bool {
        self.last_event.is_some_and(|t| now.saturating_duration_since(t) < LINGER)
    }

    /// Time to paint a new frame: the first one after being hidden, then every REPAINT.
    /// A resting ring is painted once more after it dims, then left alone (no idle repainting).
    pub(super) fn due(&self, now: Instant) -> bool {
        if !self.shown {
            return true;
        }
        let Some(p) = self.painted else { return true };
        if now.saturating_duration_since(p) < REPAINT {
            return false;
        }
        let rest_from = self.last_event.map(|t| t + LINGER);
        self.lively(now) || rest_from.is_none_or(|r| p < r)
    }

    pub(super) fn painted(&mut self, now: Instant) {
        self.painted = Some(now);
        self.shown = true;
    }

    pub(super) fn hidden(&mut self) {
        self.shown = false;
        self.painted = None;
    }

    /// The picture for this instant and where it goes (desktop pixels), or None when nothing is drawn.
    pub(super) fn render(&mut self, now: Instant, workspace: Rect) -> Option<(Pixmap, Rect)> {
        self.expire(now);
        let (px, py) = self.pos?;
        let since = self.last_event.map_or(LINGER, |t| now.saturating_duration_since(t));
        // Bright for LINGER, then dims over FADE to REST and stays there.
        let fade = if since + FADE > LINGER {
            let t = (LINGER.saturating_sub(since).as_secs_f32() / FADE.as_secs_f32()).clamp(0.0, 1.0);
            REST + (1.0 - REST) * t
        } else {
            1.0
        };
        let mut points: Vec<(i32, i32)> = self.trail.iter().map(|t| (t.0, t.1)).collect();
        points.push((px, py));
        points.extend(self.clicks.iter().map(|c| (c.0, c.1)));
        let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for (x, y) in &points {
            x0 = x0.min(*x);
            y0 = y0.min(*y);
            x1 = x1.max(*x);
            y1 = y1.max(*y);
        }
        let ws_x1 = workspace.x + workspace.width as i32;
        let ws_y1 = workspace.y + workspace.height as i32;
        let (bx0, by0) = ((x0 - PAD).max(workspace.x), (y0 - PAD).max(workspace.y));
        let (bx1, by1) = ((x1 + PAD).min(ws_x1), (y1 + PAD).min(ws_y1));
        if bx1 <= bx0 || by1 <= by0 {
            return None;
        }
        let bounds = Rect { x: bx0, y: by0, width: (bx1 - bx0) as u32, height: (by1 - by0) as u32 };
        let mut pixmap = Pixmap::new(bounds.width, bounds.height)?;
        let local = |x: i32, y: i32| ((x - bx0) as f32, (y - by0) as f32);

        // Trail: older segments thinner and fainter.
        let trail: Vec<_> = self.trail.iter().collect();
        for pair in trail.windows(2) {
            let age = now.saturating_duration_since(pair[1].2).as_secs_f32() / TRAIL.as_secs_f32();
            let alpha = (170.0 * (1.0 - age).clamp(0.0, 1.0) * fade) as u8;
            if alpha < 6 {
                continue;
            }
            let (ax, ay) = local(pair[0].0, pair[0].1);
            let (bx, by) = local(pair[1].0, pair[1].1);
            let mut pb = PathBuilder::new();
            pb.move_to(ax, ay);
            pb.line_to(bx, by);
            if let Some(path) = pb.finish() {
                line(&mut pixmap, &path, (255, 176, 32, alpha), 2.0 + 4.0 * (1.0 - age).clamp(0.0, 1.0));
            }
        }
        // Click pulses: an expanding ring that fades out.
        for (cx, cy, at) in &self.clicks {
            let t = (now.saturating_duration_since(*at).as_secs_f32() / PULSE.as_secs_f32()).clamp(0.0, 1.0);
            let (x, y) = local(*cx, *cy);
            if let Some(path) = PathBuilder::from_circle(x, y, 14.0 + 38.0 * t) {
                line(&mut pixmap, &path, (255, 70, 70, (235.0 * (1.0 - t) * fade) as u8), 5.0);
            }
            if let Some(path) = PathBuilder::from_circle(x, y, 9.0) {
                fill(&mut pixmap, &path, (255, 70, 70, (210.0 * (1.0 - t) * fade) as u8));
            }
        }
        // The ring where Jarvis's pointer is: a white rim so it shows on dark and light pages, an amber ring inside.
        let (x, y) = local(px, py);
        if let Some(path) = PathBuilder::from_circle(x, y, 17.0) {
            line(&mut pixmap, &path, (255, 255, 255, (235.0 * fade) as u8), 7.0);
            line(&mut pixmap, &path, (255, 150, 0, (255.0 * fade) as u8), 3.5);
        }
        if let Some(path) = PathBuilder::from_circle(x, y, 3.5) {
            fill(&mut pixmap, &path, (255, 150, 0, (255.0 * fade) as u8));
        }
        // Typing: three blue dots under the ring while keys are being sent.
        if let Some(k) = self.key_at {
            let t = (now.saturating_duration_since(k).as_secs_f32() / KEY_FLASH.as_secs_f32()).clamp(0.0, 1.0);
            for dx in [-12.0f32, 0.0, 12.0] {
                if let Some(path) = PathBuilder::from_circle(x + dx, y + 34.0, 4.5) {
                    fill(&mut pixmap, &path, (40, 140, 255, (245.0 * (1.0 - t) * fade) as u8));
                }
            }
        }
        Some((pixmap, bounds))
    }
}

fn paint(c: (u8, u8, u8, u8)) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c.0, c.1, c.2, c.3);
    p.anti_alias = true;
    p
}

fn line(pixmap: &mut Pixmap, path: &tiny_skia::Path, c: (u8, u8, u8, u8), width: f32) {
    let stroke = Stroke { width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
    pixmap.stroke_path(path, &paint(c), &stroke, Transform::identity(), None);
}

fn fill(pixmap: &mut Pixmap, path: &tiny_skia::Path, c: (u8, u8, u8, u8)) {
    pixmap.fill_path(path, &paint(c), tiny_skia::FillRule::Winding, Transform::identity(), None);
}

#[cfg(test)]
mod tests {
    use super::*;

    const WS: Rect = Rect { x: 0, y: 0, width: 800, height: 600 };

    fn opaque_near(p: &Pixmap, bounds: Rect, x: i32, y: i32) -> bool {
        let (lx, ly) = ((x - bounds.x) as u32, (y - bounds.y) as u32);
        (0..p.width().min(lx + 20)).skip(lx.saturating_sub(20) as usize).any(|px| {
            (ly.saturating_sub(20)..(ly + 20).min(p.height())).any(|py| p.pixel(px, py).is_some_and(|c| c.alpha() > 100))
        })
    }

    #[test]
    fn ring_is_drawn_at_the_target_and_not_before_a_move() {
        let now = Instant::now();
        let mut fx = Fxs::new();
        assert!(!fx.active(now));
        assert!(fx.render(now, WS).is_none());
        fx.feed(now, Fx::Move(300, 200));
        assert!(fx.active(now));
        let (img, b) = fx.render(now, WS).expect("ring");
        assert!(opaque_near(&img, b, 300, 200));
    }

    #[test]
    fn click_pulse_adds_a_ring_and_expires() {
        let now = Instant::now();
        let mut fx = Fxs::new();
        fx.feed(now, Fx::Move(100, 100));
        fx.feed(now, Fx::Click);
        assert_eq!(fx.clicks.len(), 1);
        let later = now + PULSE + Duration::from_millis(10);
        fx.expire(later);
        assert!(fx.clicks.is_empty());
    }

    #[test]
    fn ring_stays_on_screen_dimmed_when_idle() {
        let now = Instant::now();
        let mut fx = Fxs::new();
        fx.feed(now, Fx::Move(50, 50));
        assert!(fx.active(now + Duration::from_millis(1000)));
        let idle = now + LINGER + FADE + Duration::from_secs(600);
        assert!(fx.active(idle), "never times out");
        let (img, b) = fx.render(idle, WS).expect("resting ring");
        assert!(opaque_near(&img, b, 50, 50));
        // painted once at rest, then no idle repainting
        fx.painted(idle);
        assert!(!fx.due(idle + Duration::from_secs(5)));
        fx.feed(idle + Duration::from_secs(6), Fx::Move(60, 60));
        assert!(fx.due(idle + Duration::from_secs(7)));
    }

    #[test]
    fn click_without_a_position_is_ignored() {
        let mut fx = Fxs::new();
        fx.feed(Instant::now(), Fx::Click);
        assert!(fx.clicks.is_empty());
    }
}
