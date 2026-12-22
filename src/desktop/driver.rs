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
use super::capture_thread;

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
    fn close_button(&self, _x: i32, _y: i32) -> Option<String> {
        None
    }
    /// How long physical steps take. Only the real Windows driver follows the person's action speed;
    /// fakes run flat out.
    fn pace(&self) -> crate::settings::Pace {
        crate::settings::Pace { glide: std::time::Duration::ZERO, per_char: std::time::Duration::ZERO }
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

    // 1.5.7: a look reads the capture thread's newest frame when there is one; any miss captures the old way.
    let buffered = if request.monitor_id.is_none() && capture_thread::enabled() {
        let buf = capture_thread::global();
        let d = driver.clone();
        buf.ensure_started(move || {
            let b = CoordinateMapper::new(d.monitors().map_err(|e| e.to_string())?)
                .and_then(|m| m.bounds(None))
                .map_err(|e| e.to_string())?;
            d.capture(b).map(|i| (b, i)).map_err(|e| e.to_string())
        });
        buf.take_fresh_default(bounds)
    } else {
        None
    };
    let (frame, captured_at) = match buffered {
        Some(f) => ((*f.image).clone(), Instant::from_std(f.started)),
        None => (driver.capture(bounds)?, Instant::now()),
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
    let frame = if frame.width() > w || frame.height() > h {
        let scale =
            (f64::from(w) / f64::from(frame.width())).min(f64::from(h) / f64::from(frame.height()));
        let scaled = |n| (f64::from(n) * scale).round().max(1.0) as u32;
        image::imageops::resize(
            &frame,
            scaled(frame.width()),
            scaled(frame.height()),
            image::imageops::FilterType::Triangle,
        )
    } else {
        frame
    };
    let core = driver.core();
    let mut history = core.history.lock().unwrap();
    let obs = Observation {
        observation_id: core.sequence.fetch_add(1, Ordering::Relaxed) + 1,
        captured_at,
        bounds,
        frame: Arc::new(frame),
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

    /// Move the pointer to `to` along a human hand's path: a slight curve, quick start, slow landing (minimum-jerk),
    /// over a time that grows with the distance (a jump when the pace's glide is zero).
    /// Jarvis 1.5.32 (Joel 20 Dec 2026 11:29am: "I want to be able to see the mouse move just like a human would. It's
    /// not like a straight line that it shoots across ... It can move super fast of course but ... as if someone was
    /// actually moving a physical mouse super fast"). Steps are placed by elapsed time, so a coarse Windows timer
    /// never stretches the move. OWNER: desktop/driver.rs TEST: cargo test --lib human_path
    async fn glide(&self, to: (i32, i32)) -> Result<(), DesktopError> {
        let max = self.driver.pace().glide;
        let started = std::time::Instant::now();
        let from = if max.is_zero() { None } else { self.driver.pointer()?.map(|p| (p.0, p.1)) };
        if let Some(from) = from {
            let total = human_glide_time(from, to, max);
            loop {
                tokio::select! {
                    _ = self.token.cancelled() => return Err(DesktopError::Cancelled),
                    _ = self.interrupted.cancelled() => return Err(DesktopError::Cancelled),
                    _ = tokio::time::sleep(std::time::Duration::from_millis(8)) => {}
                }
                let t = started.elapsed().as_secs_f64() / total.as_secs_f64().max(1e-3);
                if t >= 1.0 {
                    break;
                }
                self.motion(human_point(from, to, t))?;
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
            capture_thread::global().note_input();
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

    fn close_button_at(&self, x: i32, y: i32) -> BoxFuture<'_, Option<String>> {
        let driver = self.clone();
        Box::pin(async move { tokio::task::spawn_blocking(move || driver.close_button(x, y)).await.ok().flatten() })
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

/// How long a quick human flick to a target takes: longer for longer moves, never more than the pace's glide.
pub(crate) fn human_glide_time(from: (i32, i32), to: (i32, i32), max: std::time::Duration) -> std::time::Duration {
    let dist = (f64::from(to.0 - from.0)).hypot(f64::from(to.1 - from.1));
    if dist < 2.0 {
        return std::time::Duration::ZERO;
    }
    let ms = (60.0 + dist * 0.07).min(max.as_millis() as f64).max(40.0_f64.min(max.as_millis() as f64));
    std::time::Duration::from_millis(ms as u64)
}

/// Where a hand-moved pointer is at fraction `t` (0..1) of a move: minimum-jerk speed (fast middle, soft landing)
/// on a gentle arc bowed to one side, up to 8% of the distance (at most 60 px), ending exactly on the target.
pub(crate) fn human_point(from: (i32, i32), to: (i32, i32), t: f64) -> (i32, i32) {
    let t = t.clamp(0.0, 1.0);
    let s = t * t * t * (10.0 - 15.0 * t + 6.0 * t * t);
    let (dx, dy) = (f64::from(to.0 - from.0), f64::from(to.1 - from.1));
    let dist = dx.hypot(dy);
    // Bow to the side a right hand naturally curves: clockwise for moves left-to-right, the other way back.
    let side = if dx >= 0.0 { 1.0 } else { -1.0 };
    let bend = (dist * 0.08).min(60.0) * (std::f64::consts::PI * s).sin() * side;
    let (nx, ny) = if dist > 0.0 { (-dy / dist, dx / dist) } else { (0.0, 0.0) };
    (
        (f64::from(from.0) + dx * s + nx * bend).round() as i32,
        (f64::from(from.1) + dy * s + ny * bend).round() as i32,
    )
}

#[cfg(test)]
mod human_tests {
    use super::*;
    #[test]
    fn human_path_curves_eases_and_lands_on_target() {
        use std::time::Duration;
        let (a, b) = ((100, 500), (1100, 500));
        assert_eq!(human_point(a, b, 0.0), a);
        assert_eq!(human_point(a, b, 1.0), b);
        // curved: the middle is off the straight line, but by no more than 60 px
        let mid = human_point(a, b, 0.5);
        assert!((mid.1 - 500).abs() >= 20 && (mid.1 - 500).abs() <= 60, "{mid:?}");
        // eased: the first and last tenth cover far less ground than the middle tenth
        let x = |t| human_point(a, b, t).0;
        assert!(x(0.1) - x(0.0) < (x(0.55) - x(0.45)) / 2);
        assert!(x(1.0) - x(0.9) < (x(0.55) - x(0.45)) / 2);
        // quick: a full-screen move stays within the cap, a short one is quicker
        let cap = Duration::from_millis(170);
        assert_eq!(human_glide_time((0, 0), (1920, 1080), cap), cap);
        assert!(human_glide_time((0, 0), (200, 0), cap) < Duration::from_millis(90));
        assert_eq!(human_glide_time((5, 5), (5, 5), cap), Duration::ZERO);
        assert_eq!(human_glide_time((0, 0), (900, 0), Duration::ZERO), Duration::ZERO);
    }
}
