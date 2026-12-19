//! Desktop coordinates refer to the source display, even for downscaled captures.

use std::sync::Arc;

use futures::{future::BoxFuture, stream::BoxStream};
use image::RgbaImage;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

mod driver;
pub mod fake;
pub mod ring;
pub mod stream;
mod geometry;
#[cfg(target_os = "windows")]
pub(crate) mod win32;

use driver::{DesktopCore, Driver};
pub use fake::FakeDesktop;
pub use geometry::{CoordinateMapper, LogicalPoint};
#[cfg(target_os = "windows")]
pub use win32::Win32Desktop;

/// A missing display is a real initialization error. Headless clients can opt
/// into FakeDesktop explicitly without mistaking simulated actions for real ones.
/// Jarvis drives Windows only; other targets build for shared-code checks and tests.
pub fn platform_desktop() -> Result<Arc<dyn DesktopBackend>, DesktopError> {
    #[cfg(target_os = "windows")]
    {
        Ok(Arc::new(Win32Desktop::new()?))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err(DesktopError::Unavailable(
            "Jarvis drives Windows desktops only".into(),
        ))
    }
}

pub trait DesktopBackend: Send + Sync {
    fn observe(&self, request: CaptureRequest) -> BoxFuture<'_, Result<Observation, DesktopError>>;

    /// Jarvis 1.5.8: look after an action by reading the always-on capture ring until the screen settles. Ok(None) means
    /// this backend has no ring (or it is not delivering) and the caller takes its own looks.
    fn observe_settled(&self, _request: CaptureRequest) -> BoxFuture<'_, Result<Option<Observation>, DesktopError>> {
        Box::pin(async { Ok(None) })
    }

    /// Resolve points against the named observation. Reject stale geometry and
    /// release held inputs on cancellation or failure.
    fn apply(
        &self,
        observation_id: u64,
        primitive: Primitive,
        cancellation_token: CancellationToken,
    ) -> BoxFuture<'_, Result<Receipt, DesktopError>>;

    fn events(&self) -> BoxStream<'static, Result<InputEvent, DesktopError>>;
    /// The window in front right now, without taking a screenshot. None when a backend cannot say.
    fn foreground(&self) -> BoxFuture<'_, Result<Option<WindowInfo>, DesktopError>> {
        Box::pin(async { Ok(None) })
    }
    fn release_all_inputs(&self) -> BoxFuture<'_, Result<(), DesktopError>>;
    fn capabilities(&self) -> Capabilities;
    /// Name of the capture helper, when one is used, for diagnostics.
    fn capture_backend(&self) -> Option<&'static str> {
        None
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureRequest {
    /// None selects the virtual desktop.
    pub monitor_id: Option<String>,
    /// Maximum output (width, height) in pixels, preserving aspect ratio.
    pub max_size: Option<(u32, u32)>,
}

#[derive(Clone, Debug)]
pub struct Observation {
    pub observation_id: u64,
    pub captured_at: Instant,
    pub bounds: Rect,
    pub frame: Arc<RgbaImage>,
    pub monitors: Vec<MonitorInfo>,
    pub active_window: Option<WindowInfo>,
    /// None when the pointer is outside the captured region.
    pub pointer: Option<PointerState>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub id: String,
    pub bounds: Rect,
    /// Physical pixels per logical unit.
    pub scale_factor: f64,
    pub primary: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: String,
    pub title: String,
    pub app: Option<String>,
    pub bounds: Option<Rect>,
}

/// Virtual desktop pixels. Monitors may extend left of or above the origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Each axis spans [0, 1] from the first to the last pixel of the observation.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct NormPoint {
    pub x: f64,
    pub y: f64,
}

/// A sampled pointer position, held buttons and wheel delta since the last sample.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PointerState {
    pub point: NormPoint,
    pub left: bool,
    pub right: bool,
    pub scroll: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Primitive {
    Move {
        point: NormPoint,
    },
    Click {
        point: NormPoint,
        button: MouseButton,
        count: u8,
    },
    Press {
        button: MouseButton,
    },
    Release {
        button: MouseButton,
    },
    Drag {
        from: NormPoint,
        to: NormPoint,
        button: MouseButton,
    },
    Scroll {
        target: NormPoint,
        delta: i32,
    },
    Key {
        chord: Vec<String>,
    },
    Text(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputSource {
    Physical,
    Synthetic,
}

#[derive(Clone, Debug, PartialEq)]
pub struct InputEvent {
    pub source: InputSource,
    pub at: Instant,
    pub kind: InputKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum InputKind {
    /// Relative displacement in physical pixels.
    Motion {
        dx: f64,
        dy: f64,
    },
    Button {
        button: MouseButton,
        pressed: bool,
        /// The interactive overlay handles its own clicks during review.
        on_overlay: bool,
    },
    Scroll {
        delta: i32,
    },
    Key {
        key: String,
        pressed: bool,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub capture: bool,
    pub capture_exclusion: bool,
    pub input_injection: bool,
    pub physical_input_monitoring: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub observation_id: u64,
    pub started_at: Instant,
    pub completed_at: Instant,
}

#[derive(Debug, Error)]
pub enum DesktopError {
    #[error("Desktop unavailable: {0}")]
    Unavailable(String),
    #[error("Observation {0} no longer matches the display geometry")]
    StaleObservation(u64),
    #[error("Invalid input: {0}")]
    InvalidInput(String),
    #[error("Desktop operation cancelled")]
    Cancelled,
    #[error("Desktop operation failed: {0}")]
    Backend(String),
}
