//! Jarvis 1.5.8 (Joel 19 Dec 2026 spec items 10, 11, 13, 14): the always-on capture ring.
//!
//! One capture thread grabs the screen about 30 times a second into a 1-slot ring (latest frame, frame id, capture
//! instant, and the 64x36 thumbnail made on that same thread). A look takes the ring's frame instead of capturing, so
//! the capture delay at look time is zero; the settle wait after an action reads the ring's frame ids. Nothing here
//! touches input state: Joel's mouse and clicks never pause it (test `capture_runs_while_the_pointer_is_busy`).
//!
//! Everything that is not an OS call is portable and tested here. The Windows pieces are the sources (`FrameSource`):
//! BitBlt in win32/gdi.rs, and two clearly named not-built ones below that always fail so the chain falls through.
//! Any failure leaves the old behaviour: a look with no usable ring frame captures inline.

use std::{
    io,
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use image::RgbaImage;

use super::{Rect, stream};

/// 30 FPS while a task runs, a look is recent, or the microphone is open.
pub const HOT_INTERVAL: Duration = Duration::from_millis(33);
/// 2 FPS when nothing is going on (keeps a frame at hand and keeps the laptop cool).
pub const IDLE_INTERVAL: Duration = Duration::from_millis(500);
/// After the last look the thread stays at full speed this long (a task between two steps, a one-off look).
pub const HOT_FOR: Duration = Duration::from_secs(8);
/// Never spend more than a third of one core on capture: sleep at least twice as long as a grab took.
const DUTY_FACTOR: u32 = 2;
/// A source that fails this many grabs in a row is dropped and the next source in the chain takes over.
const FAILS_BEFORE_NEXT: u32 = 3;

/// One frame in the ring.
#[derive(Debug)]
pub struct Slot {
    pub id: u64,
    pub at: Instant,
    pub bounds: Rect,
    pub frame: Arc<RgbaImage>,
    pub thumb: Arc<stream::Thumb>,
}

/// Where frames come from. Created on the capture thread (it may hold thread-bound OS handles), so no `Send` bound.
pub trait FrameSource {
    fn name(&self) -> &'static str;
    fn grab(&mut self, bounds: Rect) -> io::Result<RgbaImage>;
}

/// How a source is opened on the capture thread. An `Err` means "not available here": try the next one.
pub struct Candidate {
    pub name: &'static str,
    pub open: Box<dyn FnOnce() -> io::Result<Box<dyn FrameSource>> + Send>,
}

/// NOT BUILT in 1.5.8: Windows Graphics Capture. It needs the `windows` crate (WinRT interop, D3D11 device,
/// frame pool) and could not be written and checked blind. Always fails, so the chain moves on to the next source.
pub fn wgc_not_built() -> Candidate {
    Candidate { name: "wgc-not-built", open: Box::new(|| Err(io::Error::other("Windows Graphics Capture is not built in 1.5.8"))) }
}

/// NOT BUILT in 1.5.8: DXGI Desktop Duplication (IDXGIOutputDuplication). Same reason as above. Always fails.
pub fn dxgi_not_built() -> Candidate {
    Candidate { name: "dxgi-not-built", open: Box::new(|| Err(io::Error::other("DXGI desktop duplication is not built in 1.5.8"))) }
}

#[derive(Default)]
struct Shared {
    slot: Option<Arc<Slot>>,
    want: Option<Rect>,
    /// Name of the source that is producing frames, for diagnostics.
    source: Option<&'static str>,
}

/// The ring itself: shared between the capture thread (writer) and every look (readers).
pub struct Ring {
    shared: Mutex<Shared>,
    next_id: AtomicU64,
    /// Instant of the last look, as milliseconds since `born` (0 = never).
    touched_ms: AtomicU64,
    born: Instant,
    stop: AtomicBool,
    wake: (Mutex<()>, Condvar),
    /// Counts for tests and diagnostics.
    grabs: AtomicU64,
}

impl Default for Ring {
    fn default() -> Self {
        Self {
            shared: Mutex::default(),
            next_id: AtomicU64::new(1),
            touched_ms: AtomicU64::new(0),
            born: Instant::now(),
            stop: AtomicBool::new(false),
            wake: (Mutex::new(()), Condvar::new()),
            grabs: AtomicU64::new(0),
        }
    }
}

impl Ring {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// The capture thread stores a new frame. A frame byte-identical to the last one reuses its Arc and thumbnail (a still
    /// screen costs one hash, not a thumbnail pass), but still gets a new id: "equal frames in a row" is what settling counts.
    pub fn publish(&self, bounds: Rect, frame: RgbaImage, source: &'static str) -> Arc<Slot> {
        let previous = self.latest();
        let reuse = previous.as_ref().filter(|p| p.bounds == bounds && p.frame.dimensions() == frame.dimensions() && same_pixels(&p.frame, &frame));
        let (frame, thumb) = match reuse {
            Some(p) => (p.frame.clone(), p.thumb.clone()),
            None => {
                let frame = Arc::new(frame);
                let thumb = Arc::new(stream::Thumb::of(&frame));
                stream::register_thumb(&frame, &thumb);
                (frame, thumb)
            }
        };
        let slot = Arc::new(Slot { id: self.next_id.fetch_add(1, Ordering::Relaxed), at: Instant::now(), bounds, frame, thumb });
        let mut shared = self.shared.lock().unwrap();
        shared.slot = Some(slot.clone());
        shared.source = Some(source);
        drop(shared);
        self.grabs.fetch_add(1, Ordering::Relaxed);
        slot
    }

    pub fn latest(&self) -> Option<Arc<Slot>> {
        self.shared.lock().unwrap().slot.clone()
    }

    pub fn source(&self) -> Option<&'static str> {
        self.shared.lock().unwrap().source
    }

    pub fn grabs(&self) -> u64 {
        self.grabs.load(Ordering::Relaxed)
    }

    /// The region the thread should capture (the last one a look asked for).
    pub fn want(&self, bounds: Rect) {
        self.shared.lock().unwrap().want = Some(bounds);
    }

    pub fn wanted(&self) -> Option<Rect> {
        self.shared.lock().unwrap().want
    }

    /// A look happened: stay at full speed for a while, and wake the thread if it is sleeping at the idle rate.
    pub fn touch(&self) {
        let ms = self.born.elapsed().as_millis() as u64 + 1;
        self.touched_ms.store(ms, Ordering::Relaxed);
        self.wake.1.notify_all();
    }

    /// True when a look happened within HOT_FOR.
    pub fn hot(&self) -> bool {
        match self.touched_ms.load(Ordering::Relaxed) {
            0 => false,
            ms => (self.born.elapsed().as_millis() as u64).saturating_sub(ms) <= HOT_FOR.as_millis() as u64,
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.wake.1.notify_all();
    }

    /// A frame that is a "now" frame for a look: the same region and size, captured within `max_age`, and no earlier than
    /// `since` (the end of the last action, so a look never shows the screen from before it).
    pub fn fresh(&self, bounds: Rect, max_age: Duration, since: Option<Instant>) -> Option<Arc<Slot>> {
        let slot = self.latest()?;
        let ok = slot.bounds == bounds
            && slot.frame.dimensions() == (bounds.width, bounds.height)
            && slot.at.elapsed() <= max_age
            && since.is_none_or(|s| slot.at >= s);
        ok.then_some(slot)
    }

    /// Like `fresh`, but when the only thing wrong is "taken before `since`", wait up to `wait` for the next frame (a few
    /// milliseconds at 30 FPS). Blocking: call from a blocking thread.
    pub fn fresh_blocking(&self, bounds: Rect, max_age: Duration, since: Option<Instant>, wait: Duration) -> Option<Arc<Slot>> {
        let end = Instant::now() + wait;
        loop {
            if let Some(slot) = self.fresh(bounds, max_age, since) {
                return Some(slot);
            }
            if Instant::now() >= end {
                return None;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn sleep(&self, how_long: Duration) {
        let (lock, cvar) = &self.wake;
        let guard = lock.lock().unwrap();
        let _ = cvar.wait_timeout(guard, how_long);
    }
}

fn same_pixels(a: &RgbaImage, b: &RgbaImage) -> bool {
    a.as_raw() == b.as_raw()
}

/// Time between two grabs for the current state.
pub fn interval(active: bool, hot: bool) -> Duration {
    if active || hot { HOT_INTERVAL } else { IDLE_INTERVAL }
}

/// How long the thread sleeps after a grab that took `cost`: the rest of the interval, but never less than
/// DUTY_FACTOR times the cost, so a slow grab cannot eat the laptop.
pub fn sleep_after(interval: Duration, cost: Duration) -> Duration {
    interval.saturating_sub(cost).max(cost * DUTY_FACTOR)
}

/// The capture loop. It takes the ring and a list of sources and nothing else: no driver, no input state, no hooks.
/// Runs until the ring is stopped or dropped, or no source is left.
pub fn run(ring: Weak<Ring>, candidates: Vec<Candidate>, is_active: fn() -> bool) {
    let mut chain = candidates.into_iter();
    let mut source: Option<Box<dyn FrameSource>> = None;
    let mut fails = 0u32;
    loop {
        let Some(ring) = ring.upgrade() else { return };
        if ring.stop.load(Ordering::Relaxed) {
            return;
        }
        if source.is_none() {
            // Open the next source in the chain; one that cannot open is skipped at once.
            loop {
                let Some(candidate) = chain.next() else {
                    // Chain exhausted: nothing to capture with. Looks capture inline, as in 1.5.7.
                    tracing::warn!("capture ring: no source left, looks capture inline");
                    return;
                };
                match (candidate.open)() {
                    Ok(s) => {
                        tracing::info!("capture ring: source {}", s.name());
                        source = Some(s);
                        fails = 0;
                        break;
                    }
                    Err(error) => tracing::info!("capture ring: {} unavailable: {error}", candidate.name),
                }
            }
        }
        let hot = ring.hot();
        let step = interval(is_active(), hot);
        let Some(bounds) = ring.wanted() else {
            // No look has asked for a region yet: nothing to capture.
            ring.sleep(step);
            continue;
        };
        let started = Instant::now();
        let src = source.as_mut().unwrap();
        match src.grab(bounds) {
            Ok(frame) if frame.dimensions() == (bounds.width, bounds.height) => {
                ring.publish(bounds, frame, src.name());
                fails = 0;
            }
            Ok(_) => {} // the region changed under us; the next loop reads the new one
            Err(error) => {
                fails += 1;
                tracing::debug!("capture ring: grab failed ({fails}): {error}");
                if fails >= FAILS_BEFORE_NEXT {
                    source = None; // next source in the chain (the last one: the loop above ends the thread)
                }
            }
        }
        ring.sleep(sleep_after(step, started.elapsed()));
    }
}

/// Start the capture thread. `candidates` are tried in order on the new thread. The thread holds only a weak reference,
/// so dropping every handle to the ring ends it.
pub fn spawn(ring: &Arc<Ring>, candidates: Vec<Candidate>) -> io::Result<()> {
    let weak = Arc::downgrade(ring);
    std::thread::Builder::new()
        .name("jarvis-capture".into())
        .spawn(move || run(weak, candidates, stream::active))
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;
    use std::sync::atomic::AtomicUsize;

    const B: Rect = Rect { x: 0, y: 0, width: 640, height: 360 };

    fn shade(v: u8) -> RgbaImage {
        RgbaImage::from_pixel(640, 360, Rgba([v, v, v, 255]))
    }

    /// A source that hands out a frame whose shade follows a shared counter.
    struct Counting {
        n: Arc<AtomicUsize>,
        fail_first: usize,
    }

    impl FrameSource for Counting {
        fn name(&self) -> &'static str {
            "counting"
        }
        fn grab(&mut self, bounds: Rect) -> io::Result<RgbaImage> {
            // A constant picture: the ring reuses its thumbnail, so debug builds keep the 30 FPS pace these tests count.
            let i = self.n.fetch_add(1, Ordering::Relaxed);
            if i < self.fail_first {
                return Err(io::Error::other("grab failed"));
            }
            Ok(RgbaImage::from_pixel(bounds.width, bounds.height, Rgba([7, 0, 0, 255])))
        }
    }

    fn counting(n: &Arc<AtomicUsize>, fail_first: usize) -> Candidate {
        let n = n.clone();
        Candidate { name: "counting", open: Box::new(move || Ok(Box::new(Counting { n, fail_first }) as Box<dyn FrameSource>)) }
    }

    fn always_active() -> bool {
        true
    }

    #[test]
    fn pacing_is_30fps_when_busy_2fps_when_idle_and_never_over_a_third_of_a_core() {
        assert_eq!(interval(true, false), HOT_INTERVAL);
        assert_eq!(interval(false, true), HOT_INTERVAL);
        assert_eq!(interval(false, false), IDLE_INTERVAL);
        assert!(HOT_INTERVAL >= Duration::from_millis(30) && HOT_INTERVAL <= Duration::from_millis(34));
        assert_eq!(IDLE_INTERVAL, Duration::from_millis(500));
        // a quick grab sleeps the rest of the interval
        assert_eq!(sleep_after(HOT_INTERVAL, Duration::from_millis(3)), Duration::from_millis(30));
        // a slow grab (25 ms) sleeps twice its cost (50 ms): duty 25/75
        assert_eq!(sleep_after(HOT_INTERVAL, Duration::from_millis(25)), Duration::from_millis(50));
        // a grab slower than the interval still sleeps
        assert!(sleep_after(HOT_INTERVAL, Duration::from_millis(80)) >= Duration::from_millis(160));
    }

    #[test]
    fn a_still_screen_reuses_the_frame_and_thumbnail_but_gets_new_ids() {
        let ring = Ring::new();
        let a = ring.publish(B, shade(10), "t");
        let b = ring.publish(B, shade(10), "t");
        assert_eq!(b.id, a.id + 1);
        assert!(Arc::ptr_eq(&a.frame, &b.frame) && Arc::ptr_eq(&a.thumb, &b.thumb));
        let c = ring.publish(B, shade(200), "t");
        assert!(!Arc::ptr_eq(&b.frame, &c.frame));
        assert_ne!(b.thumb.sig, c.thumb.sig);
        // the thumbnail was filed under the frame: the look does not recompute it
        assert!(Arc::ptr_eq(&stream::thumb_of(&c.frame), &c.thumb));
    }

    #[test]
    fn fresh_wants_same_region_recent_and_after_the_last_action() {
        let ring = Ring::new();
        assert!(ring.fresh(B, stream::RING_MAX_AGE, None).is_none());
        let before_action = Instant::now();
        std::thread::sleep(Duration::from_millis(5));
        ring.publish(B, shade(1), "t");
        assert!(ring.fresh(B, stream::RING_MAX_AGE, None).is_some());
        // a frame taken before the action finished is not a "now" frame
        let after_action = Instant::now() + Duration::from_millis(1);
        assert!(ring.fresh(B, stream::RING_MAX_AGE, Some(after_action)).is_none());
        assert!(ring.fresh(B, stream::RING_MAX_AGE, Some(before_action)).is_some());
        // another region or a stale frame is not usable
        assert!(ring.fresh(Rect { width: 320, ..B }, stream::RING_MAX_AGE, None).is_none());
        std::thread::sleep(Duration::from_millis(30));
        assert!(ring.fresh(B, Duration::from_millis(10), None).is_none());
        // waiting for the next frame works when one arrives in time
        let r2 = ring.clone();
        let feeder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(15));
            r2.publish(B, shade(2), "t");
        });
        assert!(ring.fresh_blocking(B, stream::RING_MAX_AGE, Some(after_action), Duration::from_millis(200)).is_some());
        feeder.join().unwrap();
    }

    #[test]
    fn the_thread_fills_the_ring_and_only_when_a_region_is_wanted() {
        let ring = Ring::new();
        let n = Arc::new(AtomicUsize::new(0));
        spawn(&ring, vec![counting(&n, 0)]).unwrap();
        std::thread::sleep(Duration::from_millis(80));
        assert!(ring.latest().is_none(), "nothing is captured before a look asks for a region");
        ring.want(B);
        ring.touch();
        std::thread::sleep(Duration::from_millis(300));
        let slot = ring.latest().expect("frames arrive");
        assert_eq!(slot.bounds, B);
        assert!(ring.grabs() >= 5, "about 30 FPS while hot, got {} grabs in 300 ms", ring.grabs());
        assert_eq!(ring.source(), Some("counting"));
        ring.stop();
    }

    #[test]
    fn a_failing_or_not_built_source_falls_through_to_the_next() {
        let ring = Ring::new();
        let n = Arc::new(AtomicUsize::new(0));
        // wgc and dxgi are the not-built stubs; the third source fails its first 3 grabs, then works
        let chain = vec![wgc_not_built(), dxgi_not_built(), counting(&Arc::new(AtomicUsize::new(0)), usize::MAX), counting(&n, 0)];
        ring.want(B);
        ring.touch();
        spawn(&ring, chain).unwrap();
        std::thread::sleep(Duration::from_millis(400));
        assert!(ring.grabs() >= 3, "the last source in the chain produced frames");
        assert_eq!(ring.source(), Some("counting"));
        ring.stop();
    }

    #[test]
    fn an_empty_chain_ends_the_thread_and_the_ring_stays_empty() {
        let ring = Ring::new();
        ring.want(B);
        spawn(&ring, vec![wgc_not_built(), dxgi_not_built()]).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(ring.latest().is_none());
        assert!(stream::thumb_of(&Arc::new(shade(3))).coarse_ok());
    }

    #[test]
    fn dropping_the_ring_ends_the_thread() {
        let ring = Ring::new();
        let n = Arc::new(AtomicUsize::new(0));
        ring.want(B);
        ring.touch();
        spawn(&ring, vec![counting(&n, 0)]).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        drop(ring);
        std::thread::sleep(Duration::from_millis(150));
        let seen = n.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(n.load(Ordering::Relaxed), seen, "no grabs after the ring is gone");
    }

    #[test]
    fn idle_runs_at_about_2fps() {
        let ring = Ring::new();
        let n = Arc::new(AtomicUsize::new(0));
        ring.want(B);
        // never touched, global active flag off in tests: idle rate
        let weak = Arc::downgrade(&ring);
        let c = vec![counting(&n, 0)];
        let handle = std::thread::spawn(move || run(weak, c, || false));
        std::thread::sleep(Duration::from_millis(1100));
        let grabs = n.load(Ordering::Relaxed);
        assert!((2..=5).contains(&grabs), "2 FPS idle, got {grabs} grabs in 1.1 s");
        ring.stop();
        handle.join().unwrap();
    }

    /// Item 14 (Joel 19 Dec 10:20am: his own mouse and clicks never pause capture). The loop takes the ring and sources only,
    /// so there is no input state for it to depend on; this checks it behind a storm of real driver input on the fake desktop.
    #[tokio::test]
    async fn capture_runs_while_the_pointer_is_busy() {
        use crate::desktop::{DesktopBackend, FakeDesktop, MouseButton, NormPoint, Primitive};
        let ring = Ring::new();
        let n = Arc::new(AtomicUsize::new(0));
        ring.want(B);
        let weak = Arc::downgrade(&ring);
        let c = vec![counting(&n, 0)];
        let handle = std::thread::spawn(move || run(weak, c, always_active));
        let desktop = FakeDesktop::new();
        let obs = desktop.observe(Default::default()).await.unwrap();
        let before = ring.grabs();
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(300) {
            let point = NormPoint { x: 0.5, y: 0.5 };
            let _ = desktop
                .apply(obs.observation_id, Primitive::Click { point, button: MouseButton::Left, count: 1 }, Default::default())
                .await;
            let _ = desktop.apply(obs.observation_id, Primitive::Move { point }, Default::default()).await;
        }
        let during = ring.grabs() - before;
        // A paused capture would give 0 or 1 frame. Debug builds on a loaded 2-core box manage 3 or more; release does ~9.
        assert!(during >= 3, "capture kept running during clicks: {during} frames in 300 ms");
        ring.stop();
        handle.join().unwrap();
    }
}
