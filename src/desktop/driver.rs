//! Native drivers speak physical pixels. This module owns observation identity,
//! serialization of primitives, and the lifetime of synthetic inputs.

use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicI32, AtomicU64, Ordering},
    },
    time::Duration,
};

use super::*;

const HISTORY_LEN: usize = 16;

pub(super) trait Driver: Clone + Send + Sync + 'static {
    fn core(&self) -> &DesktopCore;
    fn monitors(&self) -> Result<Vec<MonitorInfo>, DesktopError>;
    fn capture(&self, bounds: Rect) -> Result<RgbaImage, DesktopError>;
    fn active_window(&self) -> Result<Option<WindowInfo>, DesktopError>;
    fn pointer(&self) -> Result<Option<(i32, i32, bool, bool)>, DesktopError>;
    fn move_to(&self, x: i32, y: i32) -> Result<(), DesktopError>;
    fn button(&self, button: MouseButton, pressed: bool) -> Result<(), DesktopError>;
    fn click_count(&self, _count: u8) {}
    fn wheel(&self, delta: i32) -> Result<(), DesktopError>;
    fn key(&self, key: &str, pressed: bool) -> Result<(), DesktopError>;
    fn type_text(&self, text: &str) -> impl Future<Output = Result<(), DesktopError>> + Send;
    fn input_events(&self) -> BoxStream<'static, Result<InputEvent, DesktopError>>;
    fn caps(&self) -> Capabilities;
    fn capture_backend(&self) -> Option<&'static str> {
        None
    }
    fn record(&self, _primitive: Primitive) {}
    /// Jarvis 1.5.8: where the always-on capture ring gets frames. `None` (the default) means this driver has no ring and
    /// every look captures inline, exactly as in 1.5.7.
    fn ring_sources(&self) -> Option<Vec<ring::Candidate>> {
        None
    }
    /// How long physical steps take. Only the real Windows driver follows the person's action speed;
    /// fakes run flat out.
    fn pace(&self) -> crate::settings::Pace {
        crate::settings::ActionSpeed::Fast.pace()
    }
}

pub(super) async fn type_chars(
    text: &str,
    pause: Duration,
    mut send: impl FnMut(char) -> Result<(), DesktopError>,
) -> Result<(), DesktopError> {
    // Skydive parity #10: the typing pace comes from the person's action speed setting.
    for ch in text.chars() {
        send(ch)?;
        if pause.is_zero() {
            tokio::task::yield_now().await;
        } else {
            tokio::time::sleep(pause).await;
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct DesktopCore {
    history: Mutex<VecDeque<Observation>>,
    sequence: AtomicU64,
    actions: tokio::sync::Mutex<()>,
    interrupt: Mutex<CancellationToken>,
    held: Mutex<Vec<Held>>,
    scroll: AtomicI32,
    /// 1.5.8: the capture ring, started by the first look that finds it usable.
    ring: Arc<ring::Ring>,
    ring_started: std::sync::atomic::AtomicBool,
    /// True once the ring thread was started: only then does a look wait for a ring frame.
    ring_live: std::sync::atomic::AtomicBool,
    /// End of the last action: a look never uses a frame captured before it.
    acted: Mutex<Option<std::time::Instant>>,
    /// Tests turn the ring on for one desktop without the process-wide switch.
    ring_forced: std::sync::atomic::AtomicBool,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Held {
    Button(MouseButton),
    Key(String),
}

impl Held {
    fn send(&self, driver: &impl Driver, down: bool) -> Result<(), DesktopError> {
        match self {
            Self::Button(b) => driver.button(*b, down),
            Self::Key(k) => driver.key(k, down),
        }
    }
}

impl DesktopCore {
    pub(super) fn wheel(&self, delta: i32) {
        self.scroll.fetch_add(delta, Ordering::Relaxed);
    }

    pub(super) fn ring(&self) -> &Arc<ring::Ring> {
        &self.ring
    }

    #[cfg(test)]
    pub(super) fn force_ring(&self) {
        self.ring_forced.store(true, Ordering::Relaxed);
    }

    fn acted(&self) -> Option<std::time::Instant> {
        *self.acted.lock().unwrap()
    }

    pub(super) fn observations(&self) -> Vec<Observation> {
        self.history.lock().unwrap().iter().cloned().collect()
    }

    pub(super) fn held(&self) -> Vec<Held> {
        self.held.lock().unwrap().clone()
    }

    fn release(&self, driver: &impl Driver) -> Result<(), DesktopError> {
        let mut held = self.held.lock().unwrap();
        let mut error = None;
        // Release in reverse press order. A failed release must not strand the
        // other inputs, and stays tracked for a subsequent release attempt.
        for i in (0..held.len()).rev() {
            match held[i].send(driver, false) {
                Ok(()) => {
                    held.remove(i);
                }
                Err(e) => error = Some(e),
            }
        }
        driver.click_count(0);
        error.map_or(Ok(()), Err)
    }

    fn resolve(&self, id: u64, monitors: &[MonitorInfo]) -> Result<Rect, DesktopError> {
        let mut history = self.history.lock().unwrap();
        history.retain(|o| o.monitors == monitors);
        history
            .iter()
            .find(|o| o.observation_id == id)
            .map(|o| o.bounds)
            .ok_or(DesktopError::StaleObservation(id))
    }
}

fn observe(driver: &impl Driver, request: CaptureRequest) -> Result<Observation, DesktopError> {
    let monitors = driver.monitors()?;
    let bounds = CoordinateMapper::new(monitors.clone())?.bounds(request.monitor_id.as_deref())?;
    let (w, h) = request.max_size.unwrap_or((bounds.width, bounds.height));
    if w == 0 || h == 0 {
        return Err(DesktopError::InvalidInput(format!("max_size {w}x{h}")));
    }

    let (frame, captured_at) = match ring_frame(driver, bounds) {
        Some(slot) => (slot.frame.clone(), Instant::from_std(slot.at)),
        None => (Arc::new(driver.capture(bounds)?), Instant::now()),
    };
    let active_window = driver.active_window()?;
    if frame.dimensions() != (bounds.width, bounds.height) || monitors != driver.monitors()? {
        return Err(DesktopError::Backend("capture geometry".into()));
    }
    let pointer = driver.pointer()?.and_then(|(x, y, left, right)| {
        Some(PointerState {
            point: NormPoint::from_pixel(bounds, x, y).ok()?,
            left,
            right,
            scroll: driver.core().scroll.swap(0, Ordering::Relaxed),
        })
    });
    let frame: Arc<RgbaImage> = if frame.width() > w || frame.height() > h {
        let scale =
            (f64::from(w) / f64::from(frame.width())).min(f64::from(h) / f64::from(frame.height()));
        let scaled = |n| (f64::from(n) * scale).round().max(1.0) as u32;
        Arc::new(image::imageops::resize(
            &*frame,
            scaled(frame.width()),
            scaled(frame.height()),
            image::imageops::FilterType::Triangle,
        ))
    } else {
        frame
    };
    let core = driver.core();
    let mut history = core.history.lock().unwrap();
    let obs = Observation {
        observation_id: core.sequence.fetch_add(1, Ordering::Relaxed) + 1,
        captured_at,
        bounds,
        frame,
        monitors,
        active_window,
        pointer,
    };
    history.retain(|o| o.monitors == obs.monitors);
    if history.len() == HISTORY_LEN {
        history.pop_front();
    }
    history.push_back(obs.clone());
    Ok(obs)
}

/// 1.5.8: a "now" frame from the capture ring, or None (no ring, ring not delivering, frame too old or from before the
/// last action) and the caller captures inline. The first look starts the ring thread; every look tells it which region
/// to grab and keeps it at full speed for a while.
fn ring_frame(driver: &impl Driver, bounds: Rect) -> Option<Arc<ring::Slot>> {
    let core = driver.core();
    let forced = core.ring_forced.load(Ordering::Relaxed);
    if !forced && !stream::ring_enabled() {
        return None;
    }
    if !core.ring_started.swap(true, Ordering::AcqRel) {
        // A driver without sources leaves the ring empty, and every look below falls back to its own capture.
        if let Some(sources) = driver.ring_sources()
            && ring::spawn(&core.ring, sources).is_ok()
        {
            core.ring_live.store(true, Ordering::Release);
        }
    }
    if !core.ring_live.load(Ordering::Acquire) && !forced {
        return None;
    }
    core.ring.want(bounds);
    core.ring.touch();
    // About three frames at 30 FPS covers the thread's first grab and a frame that landed just before the action ended.
    core.ring.fresh_blocking(bounds, stream::RING_MAX_AGE, core.acted(), Duration::from_millis(100))
}

/// 1.5.8: after an action, read the ring until the screen has settled (3 equal frames in a row, or the 300 ms window),
/// then look. Ok(None) when the ring is not delivering: the caller probes with its own looks.
fn observe_settled(driver: &impl Driver, request: CaptureRequest) -> Result<Option<Observation>, DesktopError> {
    let core = driver.core();
    let forced = core.ring_forced.load(Ordering::Relaxed);
    if !forced && !stream::ring_enabled() {
        return Ok(None);
    }
    let monitors = driver.monitors()?;
    let bounds = CoordinateMapper::new(monitors)?.bounds(request.monitor_id.as_deref())?;
    // Make sure the thread runs and is pointed at this region (this also takes the first frame).
    if ring_frame(driver, bounds).is_none() && !core.ring_live.load(Ordering::Acquire) && !core.ring_forced.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let since = core.acted();
    let end = std::time::Instant::now() + stream::RING_SETTLE_WINDOW;
    let mut settler = stream::Settler::needing(stream::RING_SETTLE_EQUAL);
    let mut seen = 0u64;
    let mut settled = false;
    loop {
        if let Some(slot) = core.ring.latest()
            && slot.id != seen
            && slot.bounds == bounds
            && since.is_none_or(|s| slot.at >= s)
        {
            // Frames from before the action ended do not count toward settling.
            seen = slot.id;
            if settler.push(slot.thumb.sig) {
                settled = true;
                break;
            }
        }
        if std::time::Instant::now() >= end {
            break;
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    if seen == 0 {
        return Ok(None); // the ring delivered nothing new: the caller probes with its own looks
    }
    crate::testhook::log_always("ring_settle", format!("settled={settled}"));
    observe(driver, request).map(Some)
}

/// Drop runs on task abort too, including while a drag is asleep between samples.
struct Action<'a, D: Driver> {
    driver: &'a D,
    token: CancellationToken,
    interrupted: CancellationToken,
    armed: bool,
}

/// Logs how long a typing step took (test hook only), on every way out.
struct TypeLog(std::time::Instant, usize);

impl Drop for TypeLog {
    fn drop(&mut self) {
        crate::testhook::log_always("act_type", format!("chars={} ms={}", self.1, self.0.elapsed().as_millis()));
    }
}

impl<D: Driver> Drop for Action<'_, D> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.driver.core().release(self.driver);
        }
    }
}

impl<D: Driver> Action<'_, D> {
    fn check(&self) -> Result<(), DesktopError> {
        if self.token.is_cancelled() || self.interrupted.is_cancelled() {
            Err(DesktopError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn set(&self, input: Held, pressed: bool) -> Result<(), DesktopError> {
        let mut held = self.driver.core().held.lock().unwrap();
        self.check()?;
        if pressed {
            if held.contains(&input) {
                return Err(DesktopError::InvalidInput(format!("duplicate {input:?}")));
            }
            input.send(self.driver, true)?;
            held.push(input);
        } else {
            input.send(self.driver, false)?;
            held.retain(|v| v != &input);
        }
        Ok(())
    }

    fn motion(&self, point: (i32, i32)) -> Result<(), DesktopError> {
        self.check()?;
        self.driver.move_to(point.0, point.1)
    }

    /// Move the pointer to `to`, gliding there over the action speed's time (a jump when that is zero).
    async fn glide(&self, to: (i32, i32)) -> Result<(), DesktopError> {
        let glide = self.driver.pace().glide;
        let started = std::time::Instant::now();
        let from = if glide.is_zero() { None } else { self.driver.pointer()?.map(|p| (p.0, p.1)) };
        if let Some(from) = from {
            let steps = (glide.as_millis() / 15).clamp(1, 60) as i64;
            for i in 1..steps {
                tokio::select! {
                    _ = self.token.cancelled() => return Err(DesktopError::Cancelled),
                    _ = self.interrupted.cancelled() => return Err(DesktopError::Cancelled),
                    _ = tokio::time::sleep(glide / steps as u32) => {}
                }
                let at = |a: i32, b: i32| (i64::from(a) + (i64::from(b) - i64::from(a)) * i / steps) as i32;
                self.motion((at(from.0, to.0), at(from.1, to.1)))?;
            }
        }
        self.motion(to)?;
        crate::testhook::log_always("act_move", format!("ms={}", started.elapsed().as_millis()));
        Ok(())
    }

    async fn run(&self, id: u64, p: &Primitive) -> Result<(), DesktopError> {
        self.check()?;
        let bounds = self.driver.core().resolve(id, &self.driver.monitors()?)?;
        match p {
            Primitive::Move { point } => self.glide(point.to_pixel(bounds)?).await?,
            Primitive::Press { button } => self.set(Held::Button(*button), true)?,
            Primitive::Release { button } => self.set(Held::Button(*button), false)?,
            Primitive::Click {
                point,
                button,
                count,
            } => {
                if *count == 0 {
                    return Err(DesktopError::InvalidInput("count=0".into()));
                }
                self.glide(point.to_pixel(bounds)?).await?;
                for i in 1..=*count {
                    self.driver.click_count(i);
                    self.set(Held::Button(*button), true)?;
                    self.set(Held::Button(*button), false)?;
                    tokio::task::yield_now().await;
                }
                self.driver.click_count(0);
            }
            Primitive::Drag { from, to, button } => {
                let (x, y) = from.to_pixel(bounds)?;
                let (end_x, end_y) = to.to_pixel(bounds)?;
                self.glide((x, y)).await?;
                self.set(Held::Button(*button), true)?;
                // Interpolate from fixed endpoints to avoid rounding drift.
                for i in 1..=12 {
                    tokio::select! {
                        _ = self.token.cancelled() => return Err(DesktopError::Cancelled),
                        _ = self.interrupted.cancelled() => return Err(DesktopError::Cancelled),
                        _ = tokio::time::sleep(Duration::from_millis(8)) => {}
                    }
                    let at = |a: i32, b: i32| {
                        (i64::from(a) + (i64::from(b) - i64::from(a)) * i / 12) as i32
                    };
                    self.motion((at(x, end_x), at(y, end_y)))?;
                }
                self.set(Held::Button(*button), false)?;
            }
            Primitive::Scroll { target, delta } => {
                self.motion(target.to_pixel(bounds)?)?;
                for _ in 0..delta.unsigned_abs() {
                    self.check()?;
                    self.driver.wheel(delta.signum())?;
                    self.driver.core().wheel(delta.signum());
                    tokio::task::yield_now().await;
                }
            }
            Primitive::Key { chord } => {
                if chord.is_empty() || chord.iter().any(String::is_empty) {
                    return Err(DesktopError::InvalidInput("chord".into()));
                }
                for key in chord {
                    self.set(Held::Key(key.clone()), true)?;
                    tokio::task::yield_now().await;
                }
                for key in chord.iter().rev() {
                    self.set(Held::Key(key.clone()), false)?;
                }
            }
            Primitive::Text(text) => {
                let typing_from = std::time::Instant::now();
                let _log = TypeLog(typing_from, text.chars().count());
                tokio::select! {
                    biased;
                    _ = self.token.cancelled() => return Err(DesktopError::Cancelled),
                    _ = self.interrupted.cancelled() => return Err(DesktopError::Cancelled),
                    result = self.driver.type_text(text) => result?,
                }
            }
        }
        self.check()
    }
}

impl<D: Driver> DesktopBackend for D {
    fn observe(&self, request: CaptureRequest) -> BoxFuture<'_, Result<Observation, DesktopError>> {
        let driver = self.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || observe(&driver, request))
                .await
                .map_err(|e| DesktopError::Backend(e.to_string()))?
        })
    }

    fn observe_settled(
        &self,
        request: CaptureRequest,
    ) -> BoxFuture<'_, Result<Option<Observation>, DesktopError>> {
        let driver = self.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || observe_settled(&driver, request))
                .await
                .map_err(|e| DesktopError::Backend(e.to_string()))?
        })
    }

    fn apply(
        &self,
        observation_id: u64,
        primitive: Primitive,
        token: CancellationToken,
    ) -> BoxFuture<'_, Result<Receipt, DesktopError>> {
        let core = self.core();
        let interrupted = core.interrupt.lock().unwrap().clone();
        Box::pin(async move {
            let _serial = core.actions.lock().await;
            let started_at = Instant::now();
            let mut action = Action {
                driver: self,
                token,
                interrupted,
                armed: true,
            };
            let result = action.run(observation_id, &primitive).await;
            action.armed = false;
            *core.acted.lock().unwrap() = Some(std::time::Instant::now());
            if let Err(e) = result {
                core.release(self)?;
                return Err(e);
            }
            self.record(primitive);
            Ok(Receipt {
                observation_id,
                started_at,
                completed_at: Instant::now(),
            })
        })
    }

    fn events(&self) -> BoxStream<'static, Result<InputEvent, DesktopError>> {
        self.input_events()
    }

    fn foreground(&self) -> BoxFuture<'_, Result<Option<WindowInfo>, DesktopError>> {
        let driver = self.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || driver.active_window())
                .await
                .map_err(|e| DesktopError::Backend(e.to_string()))?
        })
    }

    fn release_all_inputs(&self) -> BoxFuture<'_, Result<(), DesktopError>> {
        Box::pin(async move {
            std::mem::take(&mut *self.core().interrupt.lock().unwrap()).cancel();
            self.core().release(self)
        })
    }

    fn capabilities(&self) -> Capabilities {
        self.caps()
    }

    fn capture_backend(&self) -> Option<&'static str> {
        Driver::capture_backend(self)
    }
}

#[cfg(test)]
mod ring_tests {
    use super::*;

    const FULL: Rect = Rect { x: 0, y: 0, width: 1280, height: 720 };

    // Small display for the settle tests: debug builds make a 1280x720 thumbnail slow enough to blur a 300 ms window.
    const SW: u32 = 256;
    const SH: u32 = 144;
    const SMALL: Rect = Rect { x: 0, y: 0, width: SW, height: SH };

    fn small() -> FakeDesktop {
        FakeDesktop::with_monitors(vec![MonitorInfo { id: "s".into(), bounds: SMALL, scale_factor: 1.0, primary: true }]).unwrap()
    }

    fn frame() -> RgbaImage {
        RgbaImage::new(1280, 720)
    }

    #[tokio::test]
    async fn a_look_takes_the_ring_frame_instead_of_capturing() {
        let desktop = FakeDesktop::new();
        desktop.core().force_ring();
        let slot = desktop.core().ring().publish(FULL, frame(), "t");
        let obs = desktop.observe(Default::default()).await.unwrap();
        assert!(Arc::ptr_eq(&obs.frame, &slot.frame), "the look used the ring's frame, not a new capture");
    }

    #[tokio::test]
    async fn without_the_ring_a_look_captures_and_settle_defers_to_the_caller() {
        let desktop = FakeDesktop::new();
        assert!(desktop.observe_settled(Default::default()).await.unwrap().is_none());
        desktop.core().ring().publish(FULL, frame(), "t");
        let a = desktop.observe(Default::default()).await.unwrap();
        let b = desktop.observe(Default::default()).await.unwrap();
        assert!(!Arc::ptr_eq(&a.frame, &b.frame), "ring off: each look is its own capture");
    }

    #[tokio::test]
    async fn a_frame_from_before_the_last_action_is_never_a_look() {
        let desktop = FakeDesktop::new();
        let first = desktop.observe(Default::default()).await.unwrap();
        desktop.core().force_ring();
        let old = desktop.core().ring().publish(FULL, frame(), "t");
        tokio::time::sleep(Duration::from_millis(5)).await;
        let point = NormPoint { x: 0.5, y: 0.5 };
        desktop.apply(first.observation_id, Primitive::Move { point }, Default::default()).await.unwrap();
        let obs = desktop.observe(Default::default()).await.unwrap();
        assert!(!Arc::ptr_eq(&obs.frame, &old.frame), "the look after an action captured fresh");
    }

    #[tokio::test]
    async fn settle_reads_three_equal_ring_frames_and_returns_early() {
        let desktop = small();
        desktop.core().force_ring();
        let ring = desktop.core().ring().clone();
        let feeder = std::thread::spawn({
            let ring = ring.clone();
            move || {
                for i in 0..60u32 {
                    // two different frames, then the same one over and over: settles at the third equal frame
                    let shade = if i < 2 { 40 + i as u8 * 50 } else { 200 };
                    ring.publish(SMALL, RgbaImage::from_pixel(SW, SH, image::Rgba([shade, shade, shade, 255])), "t");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        });
        let started = std::time::Instant::now();
        let obs = desktop.observe_settled(Default::default()).await.unwrap().expect("settled look");
        assert!(started.elapsed() < stream::RING_SETTLE_WINDOW, "settled before the window ended: {:?}", started.elapsed());
        assert_eq!(obs.frame.get_pixel(0, 0).0[0], 200);
        feeder.join().unwrap();
    }

    #[tokio::test]
    async fn settle_gives_up_at_the_window_when_the_screen_keeps_changing() {
        let desktop = small();
        desktop.core().force_ring();
        let ring = desktop.core().ring().clone();
        let feeder = std::thread::spawn(move || {
            for i in 0..100u32 {
                let shade = (i * 37 % 250) as u8;
                ring.publish(SMALL, RgbaImage::from_pixel(SW, SH, image::Rgba([shade, shade, shade, 255])), "t");
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let started = std::time::Instant::now();
        let obs = desktop.observe_settled(Default::default()).await.unwrap();
        assert!(obs.is_some());
        assert!(started.elapsed() >= stream::RING_SETTLE_WINDOW);
        feeder.join().unwrap();
    }
}
