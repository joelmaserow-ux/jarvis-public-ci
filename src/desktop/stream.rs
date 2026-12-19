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

static BATCH_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Jarvis 1.5.7 item 8 (batched actions): called once by the real program. Off in library tests (exact capture counts).
/// JARVIS_NO_BATCH=1 turns it off in the real program too (every step takes its own look, as in 1.5.6).
pub fn enable_batch() {
    BATCH_ON.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub fn batch_enabled() -> bool {
    BATCH_ON.load(std::sync::atomic::Ordering::Relaxed) && std::env::var("JARVIS_NO_BATCH").map(|v| v.trim() != "1").unwrap_or(true)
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

// ---- Jarvis 1.5.7 item 6: changed-region crop -------------------------------------------------------------------
// The same 64x36 grid as the settle signature, kept as grey levels so two frames can be compared cell by cell. A small
// change (a menu opening, a line of text) sends Claude only the changed part; a big or doubtful change sends the lot.

pub const GRID_W: u32 = 64;
pub const GRID_H: u32 = 36;
/// A cell counts as changed when its block-average grey moved by at least this much (of 255).
pub const CELL_DIFF: u8 = 4;
/// Pixels added on every side of the changed region.
pub const CROP_PAD: u32 = 40;
/// A crop is never narrower or shorter than this (Claude needs enough around a change to read it).
pub const CROP_MIN_SIDE: u32 = 320;
/// More than this share of the screen changed: send the whole frame.
pub const CROP_MAX_PERCENT: u64 = 35;

/// Block-average grey of every cell of the 64x36 grid, row by row (every 2nd pixel sampled).
pub fn grey_grid(frame: &RgbaImage) -> Vec<u8> {
    let (w, h) = frame.dimensions();
    let mut grid = vec![0u8; (GRID_W * GRID_H) as usize];
    if w == 0 || h == 0 {
        return grid;
    }
    let raw = frame.as_raw();
    for gy in 0..GRID_H {
        let y0 = gy * h / GRID_H;
        let y1 = ((gy + 1) * h / GRID_H).max(y0 + 1).min(h);
        for gx in 0..GRID_W {
            let x0 = gx * w / GRID_W;
            let x1 = ((gx + 1) * w / GRID_W).max(x0 + 1).min(w);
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
            grid[(gy * GRID_W + gx) as usize] = (sum / n.max(1)).min(255) as u8;
        }
    }
    grid
}

/// Bounding box (x0, y0, x1, y1 with x1 and y1 exclusive, in cells) of the cells that differ; None when none do or the
/// grids are not comparable.
pub fn changed_cells(a: &[u8], b: &[u8]) -> Option<(u32, u32, u32, u32)> {
    let size = (GRID_W * GRID_H) as usize;
    if a.len() != size || b.len() != size {
        return None;
    }
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0u32, 0u32);
    for (i, (p, q)) in a.iter().zip(b).enumerate() {
        if p.abs_diff(*q) >= CELL_DIFF {
            let (cx, cy) = (i as u32 % GRID_W, i as u32 / GRID_W);
            x0 = x0.min(cx);
            y0 = y0.min(cy);
            x1 = x1.max(cx + 1);
            y1 = y1.max(cy + 1);
        }
    }
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
}

/// A region of the full frame, in frame pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CropRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// The crop for a changed-cell box on a frame of `w` x `h`: padded, at least CROP_MIN_SIDE on each side, kept inside the
/// frame. None means "send the whole frame" (frame too small, or the crop covers more than CROP_MAX_PERCENT).
pub fn crop_for(cells: (u32, u32, u32, u32), w: u32, h: u32) -> Option<CropRect> {
    let (cx0, cy0, cx1, cy1) = cells;
    if w < 2 * CROP_MIN_SIDE || h < CROP_MIN_SIDE || cx1 <= cx0 || cy1 <= cy0 || cx1 > GRID_W || cy1 > GRID_H {
        return None;
    }
    let x0 = (cx0 * w / GRID_W).saturating_sub(CROP_PAD);
    let y0 = (cy0 * h / GRID_H).saturating_sub(CROP_PAD);
    let x1 = ((cx1 * w).div_ceil(GRID_W) + CROP_PAD).min(w);
    let y1 = ((cy1 * h).div_ceil(GRID_H) + CROP_PAD).min(h);
    let grow = |lo: u32, hi: u32, limit: u32| -> (u32, u32) {
        let len = hi - lo;
        if len >= CROP_MIN_SIDE {
            return (lo, len);
        }
        let start = (lo + len / 2).saturating_sub(CROP_MIN_SIDE / 2).min(limit - CROP_MIN_SIDE);
        (start, CROP_MIN_SIDE)
    };
    let (x, cw) = grow(x0, x1, w);
    let (y, ch) = grow(y0, y1, h);
    if u64::from(cw) * u64::from(ch) * 100 > u64::from(w) * u64::from(h) * CROP_MAX_PERCENT {
        return None;
    }
    Some(CropRect { x, y, w: cw, h: ch })
}

/// The region of `new` that differs from `prev` (the frame Claude already has), or None for "send the whole frame":
/// different sizes, no cell moved (a change too small to trust), or a big change.
pub fn crop_between(prev: &RgbaImage, new: &RgbaImage) -> Option<CropRect> {
    if prev.dimensions() != new.dimensions() {
        return None;
    }
    let cells = changed_cells(&grey_grid(prev), &grey_grid(new))?;
    crop_for(cells, new.width(), new.height())
}

/// Cut a crop out of a frame.
pub fn crop_image(frame: &RgbaImage, rect: CropRect) -> RgbaImage {
    image::imageops::crop_imm(frame, rect.x, rect.y, rect.w, rect.h).to_image()
}

// ---- Jarvis 1.5.8 (items 10, 11, 13): the always-on capture ring --------------------------------------------------
// A capture thread keeps the latest frame in a 1-slot ring (desktop/ring.rs). Everything below is the portable part the
// look, the settle wait and the change check share, so none of them recompute what the capture thread already did.

/// Frames in a row with the same signature that count as settled when reading the ring (about 66 ms at 30 FPS).
pub const RING_SETTLE_EQUAL: usize = 3;
/// How long after an action to wait for the ring to settle (Joel's 150-300 ms window; the top of it).
pub const RING_SETTLE_WINDOW: Duration = Duration::from_millis(300);
/// A ring frame older than this is not a "now" frame: the look captures inline instead.
pub const RING_MAX_AGE: Duration = Duration::from_millis(100);
/// A frame needs at least this many pixels per grid cell on each axis before a thumbnail match may stand in for an
/// exact match (tiny test and browser frames compare exactly).
pub const THUMB_MIN_W: u32 = 4 * GRID_W;
pub const THUMB_MIN_H: u32 = 4 * GRID_H;

static RING_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Called once by the real program. Off in library tests (exact capture counts).
/// JARVIS_NO_STREAM=1 turns the ring off in the real program too (every look is its own BitBlt, as in 1.5.7).
pub fn enable_ring() {
    RING_ON.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub fn ring_enabled() -> bool {
    RING_ON.load(std::sync::atomic::Ordering::Relaxed) && std::env::var("JARVIS_NO_STREAM").map(|v| v.trim() != "1").unwrap_or(true)
}

static ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The controller says whether a task is running or the microphone is open. When neither, the capture thread drops to 2 FPS.
pub fn set_active(on: bool) {
    ACTIVE.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn active() -> bool {
    ACTIVE.load(std::sync::atomic::Ordering::Relaxed)
}

/// The 64x36 grey grid of one frame and its settle signature, computed once (on the capture thread) and shared.
#[derive(Debug, PartialEq, Eq)]
pub struct Thumb {
    pub grid: Vec<u8>,
    pub sig: u64,
    pub width: u32,
    pub height: u32,
}

impl Thumb {
    pub fn of(frame: &RgbaImage) -> Self {
        let grid = grey_grid(frame);
        let sig = sig_of_grid(&grid);
        Self { grid, sig, width: frame.width(), height: frame.height() }
    }

    /// True when a thumbnail comparison is trustworthy for this frame size.
    pub fn coarse_ok(&self) -> bool {
        self.width >= THUMB_MIN_W && self.height >= THUMB_MIN_H
    }

    /// Item 11: the two frames look the same at 64x36 (same size, no cell moved at all). Only for big frames.
    pub fn same_picture(&self, other: &Thumb) -> bool {
        self.coarse_ok() && (self.width, self.height) == (other.width, other.height) && self.grid == other.grid
    }
}

/// Settle signature of a grid (3 low bits dropped, as `settle_sig`).
pub fn sig_of_grid(grid: &[u8]) -> u64 {
    let quantised: Vec<u8> = grid.iter().map(|v| v >> 3).collect();
    xxh3_64(&quantised)
}

type ThumbEntry = (std::sync::Weak<RgbaImage>, std::sync::Arc<Thumb>);
static THUMBS: std::sync::Mutex<Vec<ThumbEntry>> = std::sync::Mutex::new(Vec::new());
const THUMB_CACHE: usize = 6;

/// The capture thread files the thumbnail it computed under the frame, so the look does not compute it again.
pub fn register_thumb(frame: &std::sync::Arc<RgbaImage>, thumb: &std::sync::Arc<Thumb>) {
    let Ok(mut cache) = THUMBS.lock() else { return };
    cache.retain(|(w, _)| w.strong_count() > 0);
    if cache.len() >= THUMB_CACHE {
        cache.remove(0);
    }
    cache.push((std::sync::Arc::downgrade(frame), thumb.clone()));
}

/// The thumbnail of a frame: the capture thread's if it made one, else computed now (and remembered).
pub fn thumb_of(frame: &std::sync::Arc<RgbaImage>) -> std::sync::Arc<Thumb> {
    if let Ok(cache) = THUMBS.lock()
        && let Some((_, t)) = cache.iter().find(|(w, _)| std::ptr::eq(w.as_ptr(), std::sync::Arc::as_ptr(frame)) && w.strong_count() > 0)
    {
        return t.clone();
    }
    let thumb = std::sync::Arc::new(Thumb::of(frame));
    register_thumb(frame, &thumb);
    thumb
}

/// The crop between two frames using their (shared) thumbnails: same answer as `crop_between`, without the two grid passes.
pub fn crop_between_thumbs(prev: &Thumb, new: &Thumb) -> Option<CropRect> {
    if (prev.width, prev.height) != (new.width, new.height) {
        return None;
    }
    let cells = changed_cells(&prev.grid, &new.grid)?;
    crop_for(cells, new.width, new.height)
}

/// Feed it each frame's signature in order; it says when the screen has settled.
#[derive(Default)]
pub struct Settler {
    last: Option<u64>,
    equal: usize,
    need: usize,
}

impl Settler {
    /// A settler that wants `n` equal frames in a row (the default wants SETTLE_EQUAL).
    pub fn needing(n: usize) -> Self {
        Self { last: None, equal: 0, need: n.max(1) }
    }

    pub fn push(&mut self, sig: u64) -> bool {
        if self.last == Some(sig) {
            self.equal += 1;
        } else {
            self.equal = 1;
            self.last = Some(sig);
        }
        self.equal >= if self.need == 0 { SETTLE_EQUAL } else { self.need }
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

    #[test]
    fn crop_box_maths_pads_pins_to_min_size_and_gives_up_on_big_changes() {
        // 1920x1080: one cell is 30 x 30 px.
        let small = crop_for((10, 10, 11, 11), 1920, 1080).unwrap();
        assert!(small.w >= CROP_MIN_SIDE && small.h >= CROP_MIN_SIDE, "{small:?}");
        assert!(small.x <= 300 && small.x + small.w >= 330 && small.y <= 300 && small.y + small.h >= 330, "covers the cell {small:?}");
        // Wider than the minimum: cells span 300..600 px, padded 40 each side.
        let wide = crop_for((10, 10, 20, 12), 1920, 1080).unwrap();
        assert_eq!((wide.x, wide.w), (260, 380));
        // Corner cell: clamped inside the frame.
        let corner = crop_for((0, 0, 1, 1), 1920, 1080).unwrap();
        assert_eq!((corner.x, corner.y), (0, 0));
        let far = crop_for((63, 35, 64, 36), 1920, 1080).unwrap();
        assert_eq!(far.x + far.w, 1920);
        assert_eq!(far.y + far.h, 1080);
        // Planted: a change over 35% of the screen is a whole frame; so is a tiny frame.
        assert_eq!(crop_for((0, 0, 40, 36), 1920, 1080), None);
        assert_eq!(crop_for((10, 10, 11, 11), 500, 300), None);
        assert_eq!(crop_for((5, 5, 5, 6), 1920, 1080), None);
    }

    #[test]
    fn changed_cells_find_the_box_and_ignore_noise() {
        let a = RgbaImage::from_pixel(1920, 1080, Rgba([30, 30, 30, 255]));
        let mut b = a.clone();
        for x in 600..700 {
            for y in 300..360 {
                b.put_pixel(x, y, Rgba([250, 250, 250, 255]));
            }
        }
        let cells = changed_cells(&grey_grid(&a), &grey_grid(&b)).unwrap();
        // x 600..700 -> cells 20..24, y 300..360 -> cells 10..12
        assert_eq!(cells, (20, 10, 24, 12));
        let rect = crop_between(&a, &b).unwrap();
        assert!(rect.x <= 600 && rect.x + rect.w >= 700 && rect.y <= 300 && rect.y + rect.h >= 360, "{rect:?}");
        assert_eq!(crop_image(&b, rect).dimensions(), (rect.w, rect.h));
        // identical, a one-pixel flicker, or a different size: no crop (whole frame is sent or nothing at all)
        assert_eq!(crop_between(&a, &a), None);
        let mut c = a.clone();
        c.put_pixel(5, 5, Rgba([32, 30, 30, 255]));
        assert_eq!(crop_between(&a, &c), None);
        assert_eq!(crop_between(&a, &RgbaImage::new(100, 100)), None);
        // two far corners changed: the box is huge, so the whole frame
        let mut d = a.clone();
        for (x0, y0) in [(0u32, 0u32), (1800, 1000)] {
            for x in x0..x0 + 90 {
                for y in y0..y0 + 60 {
                    d.put_pixel(x, y, Rgba([250, 250, 250, 255]));
                }
            }
        }
        assert_eq!(crop_between(&a, &d), None);
    }
}
