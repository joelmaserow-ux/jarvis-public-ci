//! The control owner serializes model, HUD and MCP requests for one session.

use std::{sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::{
    sync::{broadcast, mpsc, oneshot},
    time::Instant,
};

mod batch;
mod canvas;
mod gate;
mod instant;
mod motion;
mod native;
mod owner;
pub mod pages;
mod work;

/// Jarvis 1.2.0: the direct link a clear one-step spoken command opens with no Claude call, if any.
pub fn reflex_url(text: &str) -> Option<String> {
    // 1.5.32: an installed-app "open X" counts as a reflex too (the controller only asks is_some()).
    instant::reflex_url(text).or_else(|| instant::reflex_app(text))
}

use crate::audio::{AudioBackend, AudioError};
use crate::desktop::{
    CaptureRequest, DesktopBackend, DesktopError, MouseButton, NormPoint, Observation, Receipt,
    Rect,
};
use crate::models::{ModelBundle, ModelError, Target, Verdict};
use crate::overlay::{Overlay, OverlayError, OverlayShape, StyleChange};

/// Keep the original generation and scene revision across asynchronous work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub session_id: String,
    pub generation_id: u64,
    pub seq: u64,
    pub command_id: String,
    pub observation_id: Option<u64>,
    pub scene_revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Action,
    SceneDelta,
    SemanticAction,
}

pub type Fragment = String;
pub type Reason = String;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Update {
    Begin(Kind),
    Delta(Fragment),
    Ready(Action),
    Cancelled(Reason),
    SceneDelta {
        base_revision: u64,
        changes: Vec<OverlayShape>,
    },
    SemanticAction {
        intent: String,
        target: String,
        expected_effect: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Move {
        target: Target,
    },
    Click {
        target: Target,
        button: MouseButton,
        count: u8,
    },
    Drag {
        from: Target,
        to: Target,
    },
    Scroll {
        target: Target,
        delta: i32,
    },
    Key {
        chord: Vec<String>,
    },
    Text(String),
    Inspect {
        target: Option<Target>,
    },
    Wait(Duration),
    Stop,
    Circle {
        center: NormPoint,
        radius_px: f64,
    },
    Box {
        bounds: Rect,
    },
    Arrow {
        from: NormPoint,
        to: NormPoint,
    },
    Label {
        at: NormPoint,
        text: String,
    },
    Clear,
    /// Point at a spot with a ring and a dot.
    Point {
        at: NormPoint,
    },
    /// Write plain text on the screen, top-left corner at the point.
    Write {
        at: NormPoint,
        text: String,
    },
    /// Restyle the on-screen text: colour and size.
    Style(StyleChange),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gate {
    Allow,
    /// Expiry cancels the pending action. Only the matching HUD review can confirm.
    Review {
        deadline: Instant,
        review_id: u64,
    },
    Block(Reason),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResultMsg {
    Executed {
        receipt: Receipt,
        timings: Timings,
    },
    Verified(Evidence),
    Failed(Reason),
    Nack {
        reason: Reason,
        current_generation: u64,
        current_revision: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timings {
    pub queued: Duration,
    pub grounding: Option<Duration>,
    pub execution: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    pub observation_id: u64,
    pub verdict: Verdict,
    pub elapsed: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Ready,
    Listening,
    Running,
    Paused,
    Editing,
    Reviewing,
    Terminated,
}

/// Read-only output for a local session. Transports choose how to display it.
#[derive(Clone, Debug)]
pub enum SessionEvent {
    State(SessionState),
    Text(String),
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlStatus {
    pub state: SessionState,
    pub session_id: String,
    pub generation_id: u64,
    pub scene_revision: u64,
    pub observation_id: Option<u64>,
    pub next_seq: u64,
    pub review_id: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct ControlConfig {
    pub deadband_px: f64,
    pub double_escape_window: Duration,
    pub review_timeout: Duration,
    pub model_timeout: Duration,
    pub capture: CaptureRequest,
}

impl Default for ControlConfig {
    fn default() -> Self {
        Self {
            deadband_px: 6.,
            // Skydive parity #7: Esc twice within 1 s stops the task.
            double_escape_window: Duration::from_millis(1000),
            review_timeout: Duration::from_secs(10),
            model_timeout: Duration::from_secs(60),
            capture: CaptureRequest::default(),
        }
    }
}

#[derive(Debug, Error)]
pub enum ControlError {
    #[error("Control session is unavailable")]
    Unavailable,
    #[error("Action blocked by session state")]
    Blocked(SessionState),
    #[error("Invalid control request: {0}")]
    InvalidRequest(String),
    #[error(transparent)]
    Desktop(#[from] DesktopError),
    #[error(transparent)]
    Overlay(#[from] OverlayError),
    #[error(transparent)]
    Audio(#[from] AudioError),
    #[error(transparent)]
    Model(#[from] ModelError),
}

pub(crate) fn blocked(state: SessionState) -> bool {
    matches!(
        state,
        SessionState::Paused
            | SessionState::Terminated
            | SessionState::Editing
            | SessionState::Reviewing
    )
}

type Reply<T> = oneshot::Sender<Result<T, ControlError>>;

// Session controls stay available while a serialized desktop operation is pending.
enum Control {
    Status(Reply<ControlStatus>),
    Subscribe(Reply<broadcast::Receiver<SessionEvent>>),
    Command(String, Reply<()>),
    ClearShowMe(&'static str, Reply<bool>),
    Stop(Reply<()>),
    Interrupt(Envelope, Update, Reply<ResultMsg>),
    Confirm(u64, Reply<ResultMsg>),
    Cancel(u64, Reply<()>),
    BeginEdit(Reply<()>),
    Resume(Reply<()>),
    UndoDrawing(Reply<bool>),
    Pause(Reply<()>),
    ReplayDone(Reply<()>),
}

enum Request {
    Observe(CaptureRequest, Reply<Observation>),
    Submit(Instant, Envelope, Update, Reply<ResultMsg>),
}

/// Clones address the same owner. Only start_control creates a session.
#[derive(Clone, Debug)]
pub struct ControlHandle {
    controls: mpsc::Sender<Control>,
    requests: mpsc::Sender<Request>,
}

pub async fn start_control(
    config: ControlConfig,
    desktop: Arc<dyn DesktopBackend>,
    overlay: Arc<dyn Overlay>,
    audio: Option<Arc<dyn AudioBackend>>,
    models: ModelBundle,
) -> Result<ControlHandle, ControlError> {
    if !config.deadband_px.is_finite() || config.deadband_px < 0. {
        return Err(ControlError::InvalidRequest(
            "Invalid pointer deadband".into(),
        ));
    }
    let (controls, control_rx) = mpsc::channel(32);
    let (requests, request_rx) = mpsc::channel(32);
    // Subscribe synchronously so a broadcast backend cannot lose a stop
    // between handle delivery and the first poll of the owner task.
    let inputs = desktop.events();
    let hud = overlay.events();
    let mut owner = owner::Owner::new(config, desktop, overlay, audio, models);
    owner.listen();
    owner.present().await?;
    tokio::spawn(owner.run(control_rx, request_rx, inputs, hud));
    Ok(ControlHandle { controls, requests })
}

async fn ask<T, M>(
    sender: &mpsc::Sender<M>,
    message: impl FnOnce(Reply<T>) -> M,
) -> Result<T, ControlError> {
    let (tx, rx) = oneshot::channel();
    sender
        .send(message(tx))
        .await
        .map_err(|_| ControlError::Unavailable)?;
    rx.await.map_err(|_| ControlError::Unavailable)?
}

impl ControlHandle {
    pub async fn events(&self) -> Result<broadcast::Receiver<SessionEvent>, ControlError> {
        ask(&self.controls, Control::Subscribe).await
    }

    pub async fn status(&self) -> Result<ControlStatus, ControlError> {
        ask(&self.controls, Control::Status).await
    }

    pub async fn observe(&self, request: CaptureRequest) -> Result<Observation, ControlError> {
        ask(&self.requests, |tx| Request::Observe(request, tx)).await
    }

    pub async fn command(&self, text: String) -> Result<(), ControlError> {
        ask(&self.controls, |tx| Control::Command(text, tx)).await
    }

    /// A proposal requiring review returns a Nack without applying it. Only a
    /// matching local confirmation can resume that specific proposal.
    pub async fn submit(
        &self,
        envelope: Envelope,
        update: Update,
    ) -> Result<ResultMsg, ControlError> {
        if matches!(update, Update::Ready(Action::Stop) | Update::Cancelled(_)) {
            return ask(&self.controls, |tx| {
                Control::Interrupt(envelope, update, tx)
            })
            .await;
        }
        let queued_at = Instant::now();
        ask(&self.requests, |tx| {
            Request::Submit(queued_at, envelope, update, tx)
        })
        .await
    }

    pub async fn confirm_review(&self, review_id: u64) -> Result<ResultMsg, ControlError> {
        ask(&self.controls, |tx| Control::Confirm(review_id, tx)).await
    }

    pub async fn cancel_review(&self, review_id: u64) -> Result<(), ControlError> {
        ask(&self.controls, |tx| Control::Cancel(review_id, tx)).await
    }

    pub async fn begin_edit(&self) -> Result<(), ControlError> {
        ask(&self.controls, Control::BeginEdit).await
    }

    pub async fn resume(&self) -> Result<(), ControlError> {
        ask(&self.controls, Control::Resume).await
    }

    /// Jarvis 1.5.1 (Suite K7): "undo that" right after Jarvis drew removes its last drawing (true), instead of
    /// pressing Ctrl+Z in the app underneath. False when nothing was drawn in the last two minutes.
    pub async fn undo_drawing(&self) -> Result<bool, ControlError> {
        ask(&self.controls, Control::UndoDrawing).await
    }

    /// 1.6.25: take down a show-me drawing because the person clicked or pressed Escape / closed Jarvis. True when it did.
    /// FOUNDER-RULE Joel 21 Dec 2026: drawings never disappear on a timer.
    pub async fn clear_showme(&self, why: &'static str) -> Result<bool, ControlError> {
        ask(&self.controls, |tx| Control::ClearShowMe(why, tx)).await
    }

    /// 1.5.1: spoken "pause": hold the running task (kept; Resume carries it on).
    pub async fn pause(&self) -> Result<(), ControlError> {
        ask(&self.controls, Control::Pause).await
    }

    /// A remembered task's last step has run: the session goes back to Ready.
    pub async fn replay_done(&self) -> Result<(), ControlError> {
        ask(&self.controls, Control::ReplayDone).await
    }

    pub async fn stop(&self) -> Result<(), ControlError> {
        ask(&self.controls, Control::Stop).await
    }
}

impl Update {
    /// Reason text for a tool call withdrawn before it ran. Kept from the
    /// duplex-Live brain; Stage 2 may fold this into the Claude tool loop.
    pub(crate) const LIVE_TOOL_CANCELLED: &str = "Tool call cancelled";
}
