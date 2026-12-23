use futures::{future::BoxFuture, stream::BoxStream};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::time::Instant;

use crate::desktop::{NormPoint, Rect};

pub mod art;
pub mod svgart;
mod boxmode;
pub mod drawing;
mod fake;
mod layout;
pub mod menu;
pub mod pointerfx;

/// 1.6.23 (Suite K5 on 1.6.22, Joel 20 Dec 2026 9:38pm "I don't want a broken version"): when a task presses Escape itself
/// (closing Chrome's find bar), the Esc-to-dismiss hotkey caught Jarvis's OWN key, put it to sleep and turned the mic off,
/// so "actually, don't do that" was never heard. Jarvis's key sender stamps its Escape here; the hotkey passes a stamped
/// Escape on to the app instead of dismissing.
pub static SELF_ESC_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The Esc hotkey is wanted right now (set by the HUD thread), so a pass-through re-registers it afterwards.
pub static ESC_WANTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Called by the key sender just before it presses Escape.
pub fn note_self_escape() {
    SELF_ESC_MS.store(now_ms(), std::sync::atomic::Ordering::SeqCst);
}

/// True when Jarvis itself pressed Escape in the last 600 ms (a person pressing Escape is never stamped).
pub fn self_escape_recent() -> bool {
    let at = SELF_ESC_MS.load(std::sync::atomic::Ordering::SeqCst);
    at != 0 && now_ms().saturating_sub(at) < 600
}
mod edge;
mod native;
mod render;
#[cfg(target_os = "windows")]
mod win32;
#[cfg(target_os = "windows")]
mod tray;
#[cfg(target_os = "windows")]
pub use tray::autostart_wanted;

pub use drawing::{SizeChange, Style, StyleChange};
pub use fake::{FakeOverlay, NoopOverlay};
pub use layout::{DEFAULT_TOP_OFFSET, PillLayout};
pub use native::{NativeOverlay, START_ASLEEP, preview as preview_parts};
pub use menu::{MenuItem, PillView};
pub use render::RenderedScene;

/// The HUD for this machine: the native Win32 overlay.
pub fn platform_overlay() -> Result<std::sync::Arc<dyn Overlay>, OverlayError> {
    platform_overlay_with_top_offset(DEFAULT_TOP_OFFSET)
}

pub fn platform_overlay_with_top_offset(
    top_offset: u32,
) -> Result<std::sync::Arc<dyn Overlay>, OverlayError> {
    Ok(std::sync::Arc::new(NativeOverlay::with_top_offset(
        top_offset,
    )?))
}

pub trait Overlay: Send + Sync {
    fn present(&self, scene: Scene) -> BoxFuture<'_, Result<(), OverlayError>>;
    fn events(&self) -> BoxStream<'static, Result<OverlayEvent, OverlayError>>;
    /// Paired with restore_after_capture even if the capture itself fails.
    fn hide_for_capture(&self) -> BoxFuture<'_, Result<(), OverlayError>>;
    fn restore_after_capture(&self) -> BoxFuture<'_, Result<(), OverlayError>>;

    /// What the pill should say about listening. Overlays without a voice display ignore it.
    fn voice(&self, _view: VoiceView) -> BoxFuture<'_, Result<(), OverlayError>> {
        Box::pin(async { Ok(()) })
    }
    /// Whether Jarvis's box is in typing mode (true) or voice mode (false). Applies while the box is open.
    fn input_mode(&self, _typing: bool) -> BoxFuture<'_, Result<(), OverlayError>> {
        Box::pin(async { Ok(()) })
    }
    /// Words just heard, shown on the pill for a few seconds and kept in the settings log.
    fn heard(&self, _text: String) -> BoxFuture<'_, Result<(), OverlayError>> {
        Box::pin(async { Ok(()) })
    }
    /// Claude's reply, shown on the screen as a text item (never on the pill). Empty text removes it.
    fn reply(&self, _text: String) -> BoxFuture<'_, Result<(), OverlayError>> {
        Box::pin(async { Ok(()) })
    }
    /// Restyle the on-screen text (colour and size).
    fn style(&self, _change: StyleChange) -> BoxFuture<'_, Result<(), OverlayError>> {
        Box::pin(async { Ok(()) })
    }
    /// Facts the settings window shows.
    fn settings_info(&self, _info: SettingsInfo) -> BoxFuture<'_, Result<(), OverlayError>> {
        Box::pin(async { Ok(()) })
    }
    /// 1.6.16: asleep, Jarvis runs with every window hidden until the shortcut wakes it.
    fn sleep(&self, _asleep: bool) -> BoxFuture<'_, Result<(), OverlayError>> {
        Box::pin(async { Ok(()) })
    }
}

/// Listening state as the pill draws it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VoiceView {
    pub listening: bool,
    /// Speech is being heard or transcribed right now.
    pub hearing: bool,
    /// A short problem or progress line (microphone, model), shown in the pill's text field.
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsInfo {
    pub hotkey_ok: bool,
    pub model: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub revision: u64,
    /// Reference rectangle for normalized points on the annotation canvas.
    pub bounds: Rect,
    pub shapes: Vec<OverlayShape>,
    pub pill: PillState,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayShape {
    Circle { center: NormPoint, radius_px: f64 },
    Box { bounds: Rect },
    Arrow { from: NormPoint, to: NormPoint },
    Label { at: NormPoint, text: String },
    /// Points at a spot: a ring and a dot.
    Point { at: NormPoint },
    /// Plain text written anywhere on the screen (top-left corner at the point).
    Text { at: NormPoint, text: String },
    /// Jarvis 1.5.0: a coloured, filled drawing made of parts, each with its own animation.
    Art { parts: Vec<art::ArtPart> },
    /// Jarvis 1.6.0: one named SVG object (curves, gradients, text), drawn once and then moved, turned, tinted, animated.
    Svg(Box<svgart::SvgObj>),
    /// Jarvis 1.6.0: a change to named objects already on screen. Applied by the owner, never kept in the scene.
    Edit(Box<svgart::SvgEdit>),
}

impl OverlayShape {
    /// True while this drawing still changes with time.
    pub fn animating(&self, age: f32) -> bool {
        match self {
            OverlayShape::Art { parts } => art::animating(parts, age),
            OverlayShape::Svg(o) => svgart::animating(o, age),
            _ => false,
        }
    }
    pub fn is_art(&self) -> bool {
        matches!(self, OverlayShape::Art { .. } | OverlayShape::Svg(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PillState {
    Ready,
    Listening,
    Running,
    Paused,
    Editing,
    Reviewing(ReviewPrompt),
    Terminated,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewPrompt {
    pub review_id: u64,
    pub summary: String,
    pub deadline: Instant,
    /// Goes ahead by itself at the deadline unless stopped (send, delete, purchase). False: needs a click.
    pub auto: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OverlayEvent {
    StopClicked,
    ConfirmClicked(u64),
    CancelClicked(u64),
    BeginEdit,
    CancelEdit,
    SubmitCommand(String),
    ResumeClicked,
    /// Ctrl+Space, a tap on the pill, or the menu item or settings button.
    ToggleListen,
    /// Ctrl+D while the box is open: switch between talking and typing.
    SwitchMode,
    /// Escape or losing focus in the typing box: close the box (the draft is kept).
    CloseBox,
    /// The menu's Quit.
    Quit,
    /// 1.6.16 (Joel 20 Dec 2026: "hit ctrl shift space and Jarvis pops up and starts listening"): wake and listen.
    Summon,
    /// 1.6.16 (Joel 20 Dec 2026: "hit escape, and it does the same thing as me saying dismiss Jarvis").
    DismissKey,
    /// The person clicked the X on drawing number N (an index into `Scene::shapes`).
    DismissShape(usize),
    /// 1.6.19: a past task tapped in the tray's recent list: wake and run it again.
    RunTask(String),
    /// 1.6.20 (Joel 20 Dec 2026, idea 30): Ctrl+Shift+M: microphone properly off / back on.
    MicMute,
    /// 1.6.29 (Joel 21 Dec 2026 5:28pm: "I hit Escape ... it's still on my screen ... right-click it and hit Hide, nothing
    /// happens ... Control + Shift + Space, nothing happened either"): the main shortcut shows and hides Jarvis. Showing
    /// = wake and listen; on screen and not listening = listen; listening = take him off the screen, like "dismiss Jarvis".
    ShortcutKey,
}

#[derive(Debug, Error)]
pub enum OverlayError {
    #[error("Overlay unavailable: {0}")]
    Unavailable(String),
    #[error("Overlay operation failed: {0}")]
    Backend(String),
}
