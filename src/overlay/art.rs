//! Jarvis 1.5.0 (Joel 19 Dec 2026: "rocket drawn in one colour only", "rocket wiped", "animate it"): coloured,
//! filled drawings made of parts (polygon, line, disc), each with its own colour and a simple animation.
//! Pure maths, no window, so every rule here is tested on Linux. FIX-CLASS drawing-one-colour-outline-only
//! OWNER: overlay/art.rs TEST: cargo test --lib art::

use serde::{Deserialize, Serialize};

use crate::desktop::NormPoint;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtKind {
    Polygon,
    Line,
    Disc,
}

/// What a part does over time. Move, Fade and a non-repeating Move end and then stay put.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Anim {
    None,
    /// A flame: brightness and height jitter.
    Flicker,
    /// Grows and shrinks a little, forever.
    Pulse,
    /// Fades in over one second.
    Fade,
    /// Slides by (dx, dy) as fractions of the screen over `secs`, once or forever.
    Move { dx: f64, dy: f64, secs: f64, repeat: bool },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArtPart {
    pub kind: ArtKind,
    pub points: Vec<NormPoint>,
    /// Disc radius in pixels (unused otherwise).
    pub radius_px: f64,
    pub color: [u8; 3],
    pub filled: bool,
    pub anim: Anim,
}

/// How a part looks at `age` seconds after it was drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub dx: f64,
    pub dy: f64,
    pub alpha: f32,
    pub scale: f32,
}

/// Animations stop looking different after this long, so a flame never repaints the screen all day.
pub const MAX_ANIMATED_SECS: f32 = 90.0;

pub fn frame(part: &ArtPart, age: f32) -> Frame {
    let mut f = Frame { dx: 0.0, dy: 0.0, alpha: 1.0, scale: 1.0 };
    let age = age.min(MAX_ANIMATED_SECS);
    match part.anim {
        Anim::None => {}
        Anim::Flicker => {
            let phase = part.points.first().map_or(0.0, |p| (p.x * 13.0 + p.y * 7.0) as f32);
            f.alpha = 0.78 + 0.22 * (age * 21.0 + phase).sin().abs();
            f.scale = 1.0 + 0.18 * (age * 15.0 + phase * 1.7).sin() + 0.07 * (age * 33.0).sin();
        }
        Anim::Pulse => f.scale = 1.0 + 0.12 * (age * 4.0).sin(),
        Anim::Fade => f.alpha = (age / 1.0).clamp(0.0, 1.0),
        Anim::Move { dx, dy, secs, repeat } => {
            let secs = (secs as f32).clamp(0.2, 60.0);
            let p = if repeat { (age / secs).fract() } else { (age / secs).min(1.0) };
            let eased = f64::from(p * p * (3.0 - 2.0 * p));
            f.dx = dx * eased;
            f.dy = dy * eased;
        }
    }
    f
}

/// True while the drawing still changes with time, so the overlay knows to keep repainting it.
pub fn animating(parts: &[ArtPart], age: f32) -> bool {
    if age >= MAX_ANIMATED_SECS {
        return false;
    }
    parts.iter().any(|p| match p.anim {
        Anim::None => false,
        Anim::Flicker | Anim::Pulse => true,
        Anim::Fade => age < 1.0,
        Anim::Move { secs, repeat, .. } => repeat || age < secs as f32,
    })
}

/// A part is well formed: enough points, every point on the screen, a sane radius, a sane move.
pub fn part_valid(p: &ArtPart) -> bool {
    let on = |q: &NormPoint| (0.0..=1.0).contains(&q.x) && (0.0..=1.0).contains(&q.y);
    let shape_ok = match p.kind {
        ArtKind::Polygon => (3..=24).contains(&p.points.len()),
        ArtKind::Line => (2..=24).contains(&p.points.len()),
        ArtKind::Disc => p.points.len() == 1 && p.radius_px.is_finite() && p.radius_px > 0.0 && p.radius_px <= 4000.0,
    };
    let anim_ok = match p.anim {
        Anim::Move { dx, dy, secs, .. } => dx.is_finite() && dy.is_finite() && secs.is_finite() && secs > 0.0 && dx.abs() <= 2.0 && dy.abs() <= 2.0,
        _ => true,
    };
    shape_ok && anim_ok && p.points.iter().all(on)
}

pub const MAX_PARTS: usize = 60;

pub fn valid(parts: &[ArtPart]) -> bool {
    !parts.is_empty() && parts.len() <= MAX_PARTS && parts.iter().all(part_valid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(x: f64, y: f64) -> NormPoint {
        NormPoint { x, y }
    }
    fn part(anim: Anim) -> ArtPart {
        ArtPart { kind: ArtKind::Polygon, points: vec![pt(0.4, 0.4), pt(0.5, 0.4), pt(0.45, 0.5)], radius_px: 0.0, color: [255, 120, 0], filled: true, anim }
    }

    #[test]
    fn a_still_part_never_changes_and_never_needs_a_repaint() {
        let p = part(Anim::None);
        assert_eq!(frame(&p, 0.0), frame(&p, 30.0));
        assert!(!animating(&[p], 1.0));
    }

    #[test]
    fn a_flame_keeps_flickering_but_stops_after_the_cap() {
        let p = part(Anim::Flicker);
        assert!(animating(std::slice::from_ref(&p), 5.0));
        assert_ne!(frame(&p, 0.0), frame(&p, 0.05));
        assert!(!animating(std::slice::from_ref(&p), MAX_ANIMATED_SECS));
        let f = frame(&p, 3.3);
        assert!(f.alpha > 0.5 && f.alpha <= 1.0 && f.scale > 0.7 && f.scale < 1.3);
    }

    #[test]
    fn a_move_slides_once_then_stays_where_it_ended() {
        let p = part(Anim::Move { dx: 0.0, dy: -0.3, secs: 2.0, repeat: false });
        assert_eq!(frame(&p, 0.0).dy, 0.0);
        assert!((frame(&p, 1.0).dy + 0.15).abs() < 1e-6);
        assert!((frame(&p, 9.0).dy + 0.3).abs() < 1e-9);
        assert!(animating(std::slice::from_ref(&p), 1.0));
        assert!(!animating(std::slice::from_ref(&p), 2.5));
    }

    #[test]
    fn a_repeating_move_keeps_going() {
        let p = part(Anim::Move { dx: 0.2, dy: 0.0, secs: 2.0, repeat: true });
        assert!(animating(std::slice::from_ref(&p), 40.0));
        assert!(frame(&p, 2.5).dx < frame(&p, 1.9).dx);
    }

    #[test]
    fn bad_parts_are_refused() {
        assert!(valid(&[part(Anim::None)]));
        assert!(!valid(&[]));
        let mut off = part(Anim::None);
        off.points[0] = pt(1.5, 0.2);
        assert!(!valid(&[off]));
        let mut two = part(Anim::None);
        two.points.truncate(2);
        assert!(!valid(&[two]));
        let disc = ArtPart { kind: ArtKind::Disc, points: vec![pt(0.5, 0.5)], radius_px: 0.0, color: [1, 2, 3], filled: true, anim: Anim::None };
        assert!(!valid(&[disc]));
        assert!(!valid(&[part(Anim::Move { dx: f64::NAN, dy: 0.0, secs: 1.0, repeat: false })]));
        assert!(!valid(&vec![part(Anim::None); MAX_PARTS + 1]));
    }
}
