//! Jarvis 1.5.6 (Joel 19 Dec 2026 ~5:58pm, "always-on screen stream"): frame signatures and the settle rule.
//! A frame hash tells two things cheaply: (1) has the screen stopped changing after an action (act on the first
//! two equal frames instead of a fixed wait), and (2) is this frame the same as the one Claude already has
//! (then nothing is sent). No network, no API key; all of it runs on the laptop.

use std::time::Duration;

use image::RgbaImage;
use xxhash_rust::xxh3::xxh3_64;

/// Two consecutive frames with the same settle signature mean the screen has settled.
pub const SETTLE_EQUAL: usize = 2;
/// Most extra looks while waiting for a slow page (150-300 ms window at ~40 ms a look).
pub const SETTLE_MAX_PROBES: usize = 5;
pub const SETTLE_GAP: Duration = Duration::from_millis(40);

static SETTLE_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Called once by the real program at start-up. Off by default so fake-desktop tests count captures exactly.
pub fn enable_settle() {
    SETTLE_ON.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub fn settle_enabled() -> bool {
    SETTLE_ON.load(std::sync::atomic::Ordering::Relaxed)
}

/// Exact hash of every pixel: equal means the frames are byte-identical, so nothing needs sending.
pub fn exact_hash(frame: &RgbaImage) -> u64 {
    xxh3_64(frame.as_raw())
}

/// Coarse signature on a 64x36 grid of block-average grey (3 low bits dropped), so JPEG-level noise and a
/// one-pixel caret flicker do not keep the settle detector waiting, while any real redraw changes it.
pub fn settle_sig(frame: &RgbaImage) -> u64 {
    const GW: u32 = 64;
    const GH: u32 = 36;
    let (w, h) = frame.dimensions();
    if w == 0 || h == 0 {
        return 0;
    }
    let raw = frame.as_raw();
    let mut grid = [0u8; (GW * GH) as usize];
    for gy in 0..GH {
        let y0 = gy * h / GH;
        let y1 = ((gy + 1) * h / GH).max(y0 + 1).min(h);
        for gx in 0..GW {
            let x0 = gx * w / GW;
            let x1 = ((gx + 1) * w / GW).max(x0 + 1).min(w);
            // Sample every 2nd pixel in the block: a quarter of the work, same answer for real changes.
            let (mut sum, mut n) = (0u64, 0u64);
            let mut y = y0;
            while y < y1 {
                let mut x = x0;
                while x < x1 {
                    let i = ((y * w + x) * 4) as usize;
                    let p = &raw[i..i + 3];
                    sum += (u64::from(p[0]) * 77 + u64::from(p[1]) * 150 + u64::from(p[2]) * 29) >> 8;
                    n += 1;
                    x += 2;
                }
                y += 2;
            }
            grid[(gy * GW + gx) as usize] = ((sum / n.max(1)) >> 3) as u8;
        }
    }
    xxh3_64(&grid)
}

/// Feed it each frame's signature in order; it says when the screen has settled.
#[derive(Default)]
pub struct Settler {
    last: Option<u64>,
    equal: usize,
}

impl Settler {
    pub fn push(&mut self, sig: u64) -> bool {
        if self.last == Some(sig) {
            self.equal += 1;
        } else {
            self.equal = 1;
            self.last = Some(sig);
        }
        self.equal >= SETTLE_EQUAL
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn frame(v: u8) -> RgbaImage {
        RgbaImage::from_pixel(320, 180, Rgba([v, v, v, 255]))
    }

    #[test]
    fn identical_frames_hash_equal_and_a_change_does_not() {
        let a = frame(40);
        let mut b = frame(40);
        assert_eq!(exact_hash(&a), exact_hash(&b));
        assert_eq!(settle_sig(&a), settle_sig(&b));
        for x in 100..140 {
            for y in 60..90 {
                b.put_pixel(x, y, Rgba([240, 240, 240, 255]));
            }
        }
        assert_ne!(exact_hash(&a), exact_hash(&b));
        assert_ne!(settle_sig(&a), settle_sig(&b));
    }

    #[test]
    fn tiny_noise_is_not_a_change_for_settling_but_is_for_exact() {
        let a = frame(100);
        let mut b = frame(100);
        b.put_pixel(5, 5, Rgba([101, 100, 100, 255]));
        assert_ne!(exact_hash(&a), exact_hash(&b));
        assert_eq!(settle_sig(&a), settle_sig(&b));
    }

    #[test]
    fn settle_on_the_second_equal_frame_and_restarts_on_change() {
        let mut s = Settler::default();
        assert!(!s.push(1));
        assert!(!s.push(2));
        assert!(s.push(2));
        assert!(!s.push(3));
        assert!(s.push(3));
    }
}
