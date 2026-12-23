//! Jarvis 1.5.7 (Joel 19 Dec 2026 6:13pm, 30 FPS capture spec items 1, 10, 11/13, 14, 4): a capture thread keeps the
//! newest screen frame (with an id and the time its capture started) in a one-slot buffer, so a look at the screen
//! is a read, not a fresh capture. It captures only while a task is looking (a look "wants" the stream for 10 s),
//! so idle means 0 FPS and nothing sent. It is plain GDI BitBlt on its own thread (no DXGI/WGC: those need COM
//! crates); the person's mouse and clicks never touch it. Any error, a stale buffer or JARVIS_NO_CAPTURE_THREAD=1
//! means the caller does today's capture.
//! OWNER: desktop/capture_thread.rs TEST: cargo test --lib capture_thread

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use image::RgbaImage;

use super::Rect;

pub const FRAME_GAP: Duration = Duration::from_millis(33); // 30 FPS
const WANT_FOR: Duration = Duration::from_secs(10);
const WAIT_FOR_NEW: Duration = Duration::from_millis(100);
const MAX_ERRORS: u32 = 5;

#[derive(Clone)]
pub struct Frame {
    pub id: u64,
    /// When this frame's capture began: a frame is only newer than an input if this is after the input.
    pub started: Instant,
    pub bounds: Rect,
    pub image: Arc<RgbaImage>,
}

#[derive(Default)]
pub struct CaptureBuf {
    slot: Mutex<Option<Frame>>,
    next_id: AtomicU64,
    want_until: Mutex<Option<Instant>>,
    last_input: Mutex<Option<Instant>>,
    last_used: AtomicU64,
    started: AtomicBool,
    dead: AtomicBool,
}

static GLOBAL: std::sync::OnceLock<CaptureBuf> = std::sync::OnceLock::new();
static ON: AtomicBool = AtomicBool::new(false);

pub fn global() -> &'static CaptureBuf {
    GLOBAL.get_or_init(CaptureBuf::default)
}

/// Called once by the real program at start-up. Off by default so fake-desktop tests count captures exactly.
pub fn enable() {
    ON.store(true, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ON.load(Ordering::Relaxed) && std::env::var_os("JARVIS_NO_CAPTURE_THREAD").is_none_or(|v| v.is_empty() || v == "0")
}

impl CaptureBuf {
    pub fn latest(&self) -> Option<Frame> {
        self.slot.lock().unwrap().clone()
    }

    /// An input (click, key, scroll) has just been applied: older frames are no longer "after the action".
    pub fn note_input(&self) {
        *self.last_input.lock().unwrap() = Some(Instant::now());
    }

    pub fn wanted(&self) -> bool {
        self.want_until.lock().unwrap().is_some_and(|t| Instant::now() < t)
    }

    pub fn want(&self) {
        *self.want_until.lock().unwrap() = Some(Instant::now() + WANT_FOR);
    }

    pub fn is_dead(&self) -> bool {
        self.dead.load(Ordering::Relaxed)
    }

    /// Store a captured frame; returns its id.
    pub fn put(&self, started: Instant, bounds: Rect, image: RgbaImage) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        *self.slot.lock().unwrap() = Some(Frame { id, started, bounds, image: Arc::new(image) });
        id
    }

    /// The newest frame for `bounds` that was captured after the last input and has not been handed out before.
    /// Waits briefly for the thread's next frame; None means "capture it the old way".
    pub fn take_fresh(&self, bounds: Rect, wait: Duration) -> Option<Frame> {
        if self.is_dead() {
            return None;
        }
        self.want();
        let deadline = Instant::now() + wait;
        loop {
            if let Some(f) = self.latest() {
                let after_input = self.last_input.lock().unwrap().is_none_or(|t| f.started > t);
                // An unused frame from the last look's 10 s tail is an old screen, not the screen now.
                if f.bounds == bounds && after_input && f.started.elapsed() < FRAME_GAP * 6 && f.id > self.last_used.load(Ordering::Relaxed) {
                    self.last_used.store(f.id, Ordering::Relaxed);
                    return Some(f);
                }
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    pub fn take_fresh_default(&self, bounds: Rect) -> Option<Frame> {
        self.take_fresh(bounds, WAIT_FOR_NEW)
    }

    /// Start the thread once. `grab` returns the bounds to capture and the image; Err counts toward giving up.
    pub fn ensure_started<G>(&'static self, grab: G)
    where
        G: Fn() -> Result<(Rect, RgbaImage), String> + Send + 'static,
    {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let spawned = std::thread::Builder::new().name("jarvis-capture".into()).spawn(move || {
            let mut errors = 0u32;
            loop {
                if !self.wanted() {
                    std::thread::sleep(Duration::from_millis(40));
                    continue;
                }
                let started = Instant::now();
                match grab() {
                    Ok((bounds, image)) => {
                        errors = 0;
                        self.put(started, bounds, image);
                    }
                    Err(_) => {
                        errors += 1;
                        if errors >= MAX_ERRORS {
                            self.dead.store(true, Ordering::Relaxed);
                            return;
                        }
                    }
                }
                if let Some(rest) = FRAME_GAP.checked_sub(started.elapsed()) {
                    std::thread::sleep(rest);
                }
            }
        });
        if spawned.is_err() {
            self.dead.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r() -> Rect {
        Rect { x: 0, y: 0, width: 4, height: 4 }
    }
    fn img() -> RgbaImage {
        RgbaImage::new(4, 4)
    }

    #[test]
    fn a_frame_is_handed_out_once_and_only_if_newer() {
        let b = CaptureBuf::default();
        assert!(b.take_fresh(r(), Duration::from_millis(5)).is_none());
        let id = b.put(Instant::now(), r(), img());
        assert_eq!(b.take_fresh(r(), Duration::from_millis(5)).unwrap().id, id);
        assert!(b.take_fresh(r(), Duration::from_millis(5)).is_none(), "same frame twice would fake a settle");
        let id2 = b.put(Instant::now(), r(), img());
        assert_eq!(b.take_fresh(r(), Duration::from_millis(5)).unwrap().id, id2);
    }

    #[test]
    fn a_frame_started_before_the_input_is_not_after_the_action() {
        let b = CaptureBuf::default();
        let early = Instant::now();
        std::thread::sleep(Duration::from_millis(3));
        b.note_input();
        b.put(early, r(), img());
        assert!(b.take_fresh(r(), Duration::from_millis(5)).is_none());
        std::thread::sleep(Duration::from_millis(3));
        b.put(Instant::now(), r(), img());
        assert!(b.take_fresh(r(), Duration::from_millis(5)).is_some());
    }

    #[test]
    fn an_old_unused_frame_is_not_the_screen_now() {
        let b = CaptureBuf::default();
        let old = Instant::now();
        std::thread::sleep(FRAME_GAP * 7);
        b.put(old, r(), img());
        assert!(b.take_fresh(r(), Duration::from_millis(5)).is_none());
        b.put(Instant::now(), r(), img());
        assert!(b.take_fresh(r(), Duration::from_millis(5)).is_some());
    }

    #[test]
    fn other_bounds_fall_back_and_dead_buffer_falls_back() {
        let b = CaptureBuf::default();
        b.put(Instant::now(), r(), img());
        let other = Rect { x: 0, y: 0, width: 9, height: 9 };
        assert!(b.take_fresh(other, Duration::from_millis(5)).is_none());
        b.dead.store(true, Ordering::Relaxed);
        assert!(b.take_fresh(r(), Duration::from_millis(5)).is_none());
    }

    #[test]
    fn thread_fills_the_buffer_only_while_wanted_and_dies_on_errors() {
        static B: std::sync::OnceLock<CaptureBuf> = std::sync::OnceLock::new();
        let b = B.get_or_init(CaptureBuf::default);
        b.want();
        b.ensure_started(|| Ok((r(), img())));
        let f = b.take_fresh(r(), Duration::from_millis(500));
        assert!(f.is_some(), "thread should produce frames while wanted");
        static D: std::sync::OnceLock<CaptureBuf> = std::sync::OnceLock::new();
        let d = D.get_or_init(CaptureBuf::default);
        d.want();
        d.ensure_started(|| Err("x".into()));
        std::thread::sleep(Duration::from_millis(400));
        assert!(d.is_dead());
        assert!(d.take_fresh(r(), Duration::from_millis(5)).is_none());
    }
}
