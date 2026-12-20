//! 1.6.20 (Joel 20 Dec 2026, idea 7): a soft glow around the edge of the screen: blue while Jarvis listens,
//! amber while it works on a task, nothing while it is idle or asleep. Four thin click-through strips (not one
//! full-screen window), painted only when the state changes, so it costs nothing per frame (no heat).

use tiny_skia::{Pixmap, PremultipliedColorU8};

use super::{PillState, Rect};

/// Glow thickness in pixels.
pub const THICK: u32 = 18;
const MAX_ALPHA: f32 = 170.0;

pub const LISTENING: (u8, u8, u8) = (40, 190, 255);
pub const WORKING: (u8, u8, u8) = (255, 160, 30);

/// Which glow to show, if any.
pub fn wanted(asleep: bool, listening: bool, pill: Option<&PillState>) -> Option<(u8, u8, u8)> {
    if asleep {
        return None;
    }
    match pill {
        Some(PillState::Running) => Some(WORKING),
        _ if listening => Some(LISTENING),
        _ => None,
    }
}

fn strip(w: u32, h: u32, rgb: (u8, u8, u8), dist: impl Fn(u32, u32) -> u32) -> Option<Pixmap> {
    let mut pix = Pixmap::new(w, h)?;
    let width = w as usize;
    for (i, px) in pix.pixels_mut().iter_mut().enumerate() {
        let (x, y) = ((i % width) as u32, (i / width) as u32);
        let t = 1.0 - (dist(x, y) as f32 / THICK as f32).min(1.0);
        let a = (MAX_ALPHA * t * t) as u8;
        let pm = |c: u8| ((c as u16 * a as u16) / 255) as u8;
        if let Some(c) = PremultipliedColorU8::from_rgba(pm(rgb.0), pm(rgb.1), pm(rgb.2), a) {
            *px = c;
        }
    }
    Some(pix)
}

/// The four strips (top, bottom, left, right) for a screen, with where each goes.
pub fn strips(screen: Rect, rgb: (u8, u8, u8)) -> Vec<(Pixmap, Rect)> {
    let (w, h, t) = (screen.width, screen.height, THICK);
    if w <= 2 * t || h <= 2 * t {
        return Vec::new();
    }
    let side_h = h - 2 * t;
    let mut out = Vec::new();
    let corner = |x: u32, y: u32| x.min(y);
    if let Some(p) = strip(w, t, rgb, |x, y| corner(x.min(w - 1 - x), y)) {
        out.push((p, Rect { x: screen.x, y: screen.y, width: w, height: t }));
    }
    if let Some(p) = strip(w, t, rgb, |x, y| corner(x.min(w - 1 - x), t - 1 - y)) {
        out.push((p, Rect { x: screen.x, y: screen.y + (h - t) as i32, width: w, height: t }));
    }
    if let Some(p) = strip(t, side_h, rgb, |x, _| x) {
        out.push((p, Rect { x: screen.x, y: screen.y + t as i32, width: t, height: side_h }));
    }
    if let Some(p) = strip(t, side_h, rgb, |x, _| t - 1 - x) {
        out.push((p, Rect { x: screen.x + (w - t) as i32, y: screen.y + t as i32, width: t, height: side_h }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glow_follows_state_and_fades_inward() {
        assert_eq!(wanted(true, true, Some(&PillState::Running)), None);
        assert_eq!(wanted(false, true, Some(&PillState::Running)), Some(WORKING));
        assert_eq!(wanted(false, true, Some(&PillState::Ready)), Some(LISTENING));
        assert_eq!(wanted(false, false, Some(&PillState::Ready)), None);
        let s = strips(Rect { x: 0, y: 0, width: 400, height: 300 }, LISTENING);
        assert_eq!(s.len(), 4);
        let (top, r) = &s[0];
        assert_eq!((r.width, r.height), (400, THICK));
        let edge = top.pixel(200, 0).unwrap().alpha();
        let inner = top.pixel(200, THICK - 1).unwrap().alpha();
        assert!(edge > 150 && inner < 5, "{edge} {inner}");
    }
}
