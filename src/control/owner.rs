//! The only writer of session state. Slow work is polled alongside input and
//! HUD events. A second operation cannot start until the first one has drained.
use std::collections::VecDeque;

use futures::{StreamExt, future::BoxFuture, stream::BoxStream};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::desktop::{InputEvent, InputKind, InputSource};
use crate::models::{BrainEvent, BrainInput, Ctx, Output, SpeechEvent};
use crate::overlay::{OverlayEvent, PillState, Scene, StyleChange};

use super::{batch, work::Work, *};
use SessionState::*;

mod dialogue;
use dialogue::{BrainStep, Destination, Dialogue, Microphone};
mod review;
use review::Pending;

const MAX_AUDIO_CHUNKS: usize = 512;
const MAX_AUDIO_SAMPLES: usize = 24_000 * 60;
/// Words sent to the brain when the person taps Resume on a paused task.
/// Added when the pause cut a step off mid-way, so Claude never takes it as done.
const CUT_NOTE: &str = "The pause cut off your last step before it finished: a drawing you had just sent is NOT on screen, and a click or typing may not have happened. Look, then do that step again if the task still needs it. ";
const CONTINUE_NOTE: &str = "The person paused you and has now pressed Resume. Continue the same task from the current screen. Take a fresh look first, the screen may have changed. The task was: ";

type Job = BoxFuture<'static, (Work, Completion)>;

enum TurnWork {
    Dialogue(Result<BrainStep, String>),
    Playback(Result<(), AudioError>),
    Job(Box<Work>, Completion),
    Speech(Option<Result<SpeechEvent, ModelError>>),
}

async fn next_work(
    dialogue: &mut Option<Dialogue>,
    playback: &mut Option<BoxFuture<'static, Result<(), AudioError>>>,
    job: &mut Option<Job>,
    speech: &mut Option<Microphone>,
    has_pending: bool,
) -> TurnWork {
    let has_job = job.is_some();
    let busy = has_job || playback.is_some() || has_pending;
    let has_dialogue = dialogue.is_some();
    let speech_ready = speech.is_some() && !has_pending && (!has_job || has_dialogue);
    let audio_sink = dialogue
        .as_ref()
        .filter(|_| playback.is_some() && speech_ready)
        .map(|brain| brain.input.clone());
    let poll_dialogue = async {
        dialogue
            .as_mut()
            .unwrap()
            .next_event(has_job, has_pending, busy)
            .await
    };
    let poll_speech = async {
        if let Some(input) = audio_sink {
            // We are the only producer. Wait for space for this PCM
            // chunk plus the outstanding tool result and its frame, but do not
            // let a closed brain channel impersonate microphone EOF.
            let _ = input.reserve_many(3).await;
        }
        speech.as_mut().unwrap().events.next().await
    };
    if busy {
        tokio::select! {
            biased;
            // Urgent withdrawals and errors must preempt busy work.
            event = poll_dialogue, if has_dialogue => TurnWork::Dialogue(event),
            result = async { playback.as_mut().unwrap().await }, if playback.is_some() => {
                TurnWork::Playback(result)
            }
            (work, completion) = async { job.as_mut().unwrap().await }, if job.is_some() => {
                TurnWork::Job(Box::new(work), completion)
            }
            event = poll_speech, if speech_ready => TurnWork::Speech(event),
        }
    } else {
        tokio::select! {
            biased;
            // While idle, queued user speech wins over an ordinary Brain completion.
            event = poll_speech, if speech_ready => TurnWork::Speech(event),
            event = poll_dialogue, if has_dialogue => TurnWork::Dialogue(event),
        }
    }
}

enum Completion {
    Prompt(Option<Reply<()>>, Result<BrainInput, ControlError>),
    Proposed(Destination, Result<(), ControlError>),
    Rechecked(Destination, Result<Gate, ControlError>),
    Submitted(Destination, Result<ResultMsg, ControlError>),
    Observed(Reply<Observation>, Result<Observation, ControlError>),
    Annotated(
        Destination,
        Result<Vec<OverlayShape>, ControlError>,
        Option<ResultMsg>,
    ),
}

pub(super) struct Owner {
    status: ControlStatus,
    events: broadcast::Sender<SessionEvent>,
    job: Option<Job>,
    last: Option<Observation>,
    capture_request: CaptureRequest,
    token: CancellationToken,
    config: ControlConfig,
    desktop: Arc<dyn DesktopBackend>,
    overlay: Arc<dyn Overlay>,
    audio: Option<Arc<dyn AudioBackend>>,
    models: ModelBundle,
    shapes: Vec<OverlayShape>,
    /// When Jarvis last added a drawing (1.5.1: "undo that" removes it).
    drawn_at: Option<Instant>,
    /// The screen rectangle the drawings were made on: they stay put after stop or pause wipes `last`.
    drawn_bounds: Option<Rect>,
    /// The drawing as it was before each recent change, newest last: what "undo that" goes back to.
    undo: Vec<Vec<OverlayShape>>,
    /// 1.6.25: when a show-me drawing went up; it stays until a click, Escape/close, or Jarvis clears it (no timer).
    showme_at: Option<Instant>,
    last_escape: Option<Instant>,
    /// The instruction of the brain task now running, kept so a pause can be resumed (Jarvis 1.5.1).
    task_text: Option<String>,
    /// A paused task waiting for Resume.
    paused_task: Option<String>,
    /// The pause stopped a step before it finished.
    step_cut: bool,
    /// Set by `resume` so the continue turn keeps the original instruction as the task.
    resuming: Option<String>,
    repeats: gate::RepeatGuard,
    pending: Option<Pending>,
    active_command: Option<String>,
    review_observation: Option<u64>,
    /// Frames that went out of date only because Jarvis's own Claude step ran (Joel 18 Dec 2026: "click the
    /// address bar, type, Enter" came as one batch and every step after the click was refused as stale).
    own_frames: Vec<u64>,
    brain_step_from: Option<Option<u64>>,
    instant_turn: bool,
    audio_queue: VecDeque<Vec<i16>>,
    dialogue: Option<Dialogue>,
    speech: Option<Microphone>,
    playback: Option<BoxFuture<'static, Result<(), AudioError>>>,
    /// 1.5.7 item 8: what the dialogue knows about the reply being run (queued steps, reply still open).
    batch: Arc<batch::Batch>,
    /// A step of the reply in flight failed: the rest of that reply is answered "not done" instead of run.
    abort_batch: bool,
    /// `last` is the screen from before some steps whose look was skipped (see `Work::stale`).
    frame_stale: bool,
}

impl Owner {
    pub(super) fn new(
        config: ControlConfig,
        desktop: Arc<dyn DesktopBackend>,
        overlay: Arc<dyn Overlay>,
        audio: Option<Arc<dyn AudioBackend>>,
        models: ModelBundle,
    ) -> Self {
        Self {
            events: broadcast::channel(256).0,
            status: ControlStatus {
                session_id: Uuid::new_v4().to_string(),
                generation_id: 1,
                scene_revision: 0,
                observation_id: None,
                next_seq: 1,
                state: Ready,
                review_id: None,
            },
            token: CancellationToken::new(),
            job: None,
            last: None,
            capture_request: config.capture.clone(),
            config,
            desktop,
            overlay,
            audio,
            models,
            shapes: Vec::new(),
            drawn_at: None,
            drawn_bounds: None,
            undo: Vec::new(),
            showme_at: None,
            last_escape: None,
            task_text: None,
            paused_task: None,
            step_cut: false,
            resuming: None,
            repeats: gate::RepeatGuard::default(),
            pending: None,
            active_command: None,
            review_observation: None,
            own_frames: Vec::new(),
            brain_step_from: None,
            instant_turn: false,
            audio_queue: VecDeque::new(),
            dialogue: None,
            speech: None,
            playback: None,
            batch: Arc::default(),
            abort_batch: false,
            frame_stale: false,
        }
    }

    pub(super) async fn run(
        mut self,
        mut controls: mpsc::Receiver<Control>,
        mut requests: mpsc::Receiver<Request>,
        inputs: BoxStream<'static, Result<InputEvent, DesktopError>>,
        hud: BoxStream<'static, Result<OverlayEvent, OverlayError>>,
    ) {
        let mut inputs = inputs.fuse();
        let mut hud = hud.fuse();
        let mut state = self.status.state;
        loop {
            let draining_audio = self.finish_if_idle().await;
            if state != self.status.state {
                state = self.status.state;
                let _ = self.events.send(SessionEvent::State(state));
            }
            let deadline = self
                .pending
                .as_ref()
                .map(|review| review.prompt.deadline)
                .or_else(|| self.dialogue.as_ref().map(|brain| brain.deadline));
            let backlogged = self.dialogue.as_ref().and_then(Dialogue::backlogged);
            let has_pending = self.pending.is_some();
            let can_request = self.job.is_none();
            let has_work = self.dialogue.is_some()
                || self.job.is_some()
                || self.playback.is_some()
                || (self.speech.is_some() && !has_pending);
            tokio::select! {
                biased;
                _ = async { tokio::time::sleep_until(deadline.unwrap()).await }, if deadline.is_some() => {
                    if has_pending && self.auto_proceed().await {
                        continue;
                    }
                    self.pause_with_error(if has_pending {
                        "Confirmation expired. The action was cancelled.".into()
                    } else {
                        ModelError::DeadlineExceeded.to_string()
                    }).await;
                }
                Some(input) = inputs.next() => match input {
                    Ok(event) => self.input(event).await,
                    Err(_) => { let _ = self.interrupt(Terminated).await; }
                },
                Some(event) = hud.next() => match event {
                    Ok(event) => self.overlay_event(event).await,
                    Err(_) => { let _ = self.interrupt(Terminated).await; }
                },
                control = controls.recv() => match control {
                    Some(control) => self.control(control).await,
                    None => break,
                },
                work = next_work(
                    &mut self.dialogue,
                    &mut self.playback,
                    &mut self.job,
                    &mut self.speech,
                    has_pending,
                ), if has_work => match work {
                    TurnWork::Dialogue(event) => self.brain_event(event).await,
                    TurnWork::Playback(result) => {
                        self.playback = None;
                        if let Err(error) = result {
                            self.pause_with_error(error).await;
                        } else {
                            self.start_playback();
                        }
                    }
                    TurnWork::Job(work, completion) => {
                        let work = *work;
                        self.job = None;
                        self.active_command = None;
                        self.review_observation = match completion {
                            Completion::Rechecked(..) => self.status.observation_id,
                            _ => None,
                        };
                        self.last = work.last;
                        self.frame_stale = work.stale && self.last.is_some();
                        self.capture_request = work.capture_request;
                        let previous = self.status.observation_id;
                        self.status.observation_id = self.last.as_ref().map(|o| o.observation_id);
                        match (self.brain_step_from.take(), &completion) {
                            (Some(Some(from)), Completion::Submitted(_, Ok(_))) if Some(from) == previous => {
                                if previous != self.status.observation_id {
                                    self.own_frames.push(from);
                                    if self.own_frames.len() > 8 {
                                        self.own_frames.remove(0);
                                    }
                                }
                            }
                            (Some(_), _) => self.own_frames.clear(),
                            (None, _) => {}
                        }
                        match (work.marker, completion) {
                            (Some(marker), Completion::Submitted(reply, Ok(receipt))) => {
                                self.annotate(reply, vec![marker], Some(receipt));
                            }
                            (_, completion) => self.complete(completion).await,
                        }
                    }
                    TurnWork::Speech(speech) => self.speech_event(speech).await,
                },
                permit = async { backlogged.as_ref().unwrap().reserve().await }, if backlogged.is_some() => {
                    // Release the reservation before the sole producer drains feedback first.
                    drop(permit);
                    self.dialogue.as_mut().unwrap().flush_input();
                }
                request = requests.recv(), if can_request => match request {
                    Some(Request::Submit(queued_at, envelope, update, reply)) => {
                        let reply = Destination { queued: queued_at.elapsed(), ..reply.into() };
                        self.submit(envelope, update, reply).await;
                    }
                    Some(Request::Observe(request, reply)) => {
                        if blocked(self.status.state) {
                            let _ = reply.send(Err(ControlError::Blocked(self.status.state)));
                            continue;
                        }
                        let mut work = self.work();
                        self.job = Some(Box::pin(async move {
                            let result = work.capture(request).await;
                            (work, Completion::Observed(reply, result))
                        }));
                    }
                    None => break,
                },
                _ = tokio::time::sleep(Duration::from_millis(50)), if draining_audio => {}
            }
        }
        let _ = self.interrupt(Terminated).await;
    }

    async fn control(&mut self, control: Control) {
        match control {
            Control::Confirm(id, reply) => self.confirm_review(id, reply.into()).await,
            Control::Cancel(id, reply) => {
                let _ = reply.send(self.cancel_review(id).await);
            }
            Control::Status(reply) => {
                let _ = reply.send(Ok(self.status.clone()));
            }
            Control::Subscribe(reply) => {
                let _ = reply.send(Ok(self.events.subscribe()));
            }
            Control::Stop(reply) => {
                let _ = reply.send(self.interrupt(Terminated).await);
            }
            Control::BeginEdit(reply) => {
                let _ = reply.send(self.begin_edit().await);
            }
            Control::Resume(reply) => {
                let _ = reply.send(self.resume().await);
            }
            Control::Pause(reply) => {
                let result = if self.status.state == Running { self.interrupt(Paused).await } else { Ok(()) };
                let _ = reply.send(result);
            }
            Control::ClearShowMe(why, reply) => {
                let up = self.clear_showme(why).await;
                let _ = reply.send(Ok(up));
            }
            Control::UndoDrawing(reply) => {
                let recent = self.drawn_at.is_some_and(|at| at.elapsed() <= std::time::Duration::from_secs(120));
                let before = if recent { self.undo.pop() } else { None };
                let undone = before.is_some();
                if let Some(before) = before {
                    self.shapes = before;
                }
                if undone {
                    self.status.scene_revision += 1;
                    if self.shapes.is_empty() {
                        self.drawn_at = None;
                    }
                    let _ = self.present().await.inspect_err(|error| self.report_error(error));
                }
                let _ = reply.send(Ok(undone));
            }
            Control::Interrupt(envelope, update, reply) => {
                self.submit(envelope, update, reply.into()).await;
            }
            Control::Command(text, reply) => self.command(text, Some(reply)).await,
            Control::ReplayDone(reply) => {
                // A replay has no brain turn to end it: the run loop's finish_if_idle moves it to Ready.
                if self.status.state == Running && self.dialogue.is_none() {
                    self.instant_turn = true;
                }
                let _ = reply.send(Ok(()));
            }
        }
    }

    async fn overlay_event(&mut self, event: OverlayEvent) {
        match event {
            OverlayEvent::StopClicked => {
                let _ = self.interrupt(Terminated).await;
            }
            OverlayEvent::BeginEdit => {
                let _ = self.begin_edit().await;
            }
            OverlayEvent::CancelEdit => {
                if self.status.state == Editing {
                    let _ = self.interrupt(Paused).await;
                }
            }
            OverlayEvent::ResumeClicked => {
                if matches!(self.status.state, Paused | Editing) {
                    let _ = self.resume().await;
                }
            }
            OverlayEvent::ConfirmClicked(id) => {
                self.confirm_review(id, Destination::default()).await
            }
            OverlayEvent::CancelClicked(id) => {
                let _ = self.cancel_review(id).await;
            }
            OverlayEvent::SubmitCommand(text) => {
                if self.status.state == Editing {
                    self.command(text, None).await;
                }
            }
            OverlayEvent::DismissShape(index) => {
                if index < self.shapes.len() {
                    self.shapes.remove(index);
                    // Cleared on purpose stays cleared: "undo that" must not bring it back.
                    self.undo.clear();
                    let _ = self.present().await.inspect_err(|error| self.report_error(error));
                }
            }
            // Listening and Quit belong to the voice app loop, which subscribes to the same events.
            OverlayEvent::ToggleListen
            | OverlayEvent::ShortcutKey
            | OverlayEvent::SwitchMode
            | OverlayEvent::CloseBox
            | OverlayEvent::Quit
            | OverlayEvent::Summon
            | OverlayEvent::DismissKey
            | OverlayEvent::RunTask(_)
            | OverlayEvent::MicMute => {}
        }
    }

    /// FOUNDER-RULE Joel 19 Dec 2026: "When I move my mouse I don't want it to just stop working."
    /// Physical mouse and keyboard input NEVER pauses or cancels a task. The only input gestures that act are
    /// the double Escape (stop) and a single Escape while a confirm prompt is showing (back out of the prompt).
    /// 1.6.25: take down a show-me drawing. True when one was up.
    async fn clear_showme(&mut self, why: &'static str) -> bool {
        let up = self.showme_at.is_some() && !self.shapes.is_empty();
        if up {
            self.shapes.clear();
            self.undo.clear();
            self.drawn_at = None;
            self.status.scene_revision += 1;
            crate::testhook::log_always("showme_clear", why);
            let _ = self.present().await.inspect_err(|error| self.report_error(error));
        }
        self.showme_at = None;
        crate::showme::set_drawn(false);
        up
    }

    async fn input(&mut self, event: InputEvent) {
        if event.source == InputSource::Synthetic {
            return;
        }
        // 1.6.25 (A2279): a show-me drawing stays until the person clicks or presses Escape (or closes Jarvis / Jarvis
        // clears it). FOUNDER-RULE Joel 21 Dec 2026 11:01am: "I do not want it to disappear automatically without me
        // telling it to or me making it disappear". Jarvis's own clicks are Synthetic and never count.
        if self.showme_at.is_some() {
            let why = match &event.kind {
                InputKind::Button { pressed: true, .. } => Some("click"),
                InputKind::Key { key, pressed: true }
                    if (key.eq_ignore_ascii_case("Escape") || key.eq_ignore_ascii_case("Esc")) && self.status.state != Editing =>
                {
                    Some("escape")
                }
                _ => None,
            };
            if let Some(why) = why {
                self.clear_showme(why).await;
            }
        }
        let InputKind::Key { key, pressed: true } = event.kind else {
            return;
        };
        // Esc in the text box belongs to the text box, not to the stop gesture.
        if !(key.eq_ignore_ascii_case("Escape") || key.eq_ignore_ascii_case("Esc"))
            || self.status.state == Editing
        {
            return;
        }
        if self
            .last_escape
            .replace(event.at)
            .and_then(|last| event.at.checked_duration_since(last))
            .is_some_and(|gap| gap <= self.config.double_escape_window)
        {
            self.last_escape = None;
            let _ = self.interrupt(Terminated).await;
            return;
        }
        if self.status.state == Reviewing {
            let _ = self.interrupt(Paused).await;
        }
    }

    async fn begin_edit(&mut self) -> Result<(), ControlError> {
        if self.status.state == Terminated {
            return Err(ControlError::Blocked(Terminated));
        }
        self.interrupt(Editing).await
    }

    async fn resume(&mut self) -> Result<(), ControlError> {
        if self.status.state == Reviewing {
            return Err(ControlError::Blocked(Reviewing));
        }
        if matches!(self.status.state, Terminated | Paused | Editing) {
            self.last_escape = None;
            let task = self.paused_task.take();
            let resumable = self.status.state != Terminated;
            self.status.state = Ready;
            self.listen();
            self.present().await?;
            // Jarvis 1.5.1 (Joel 19 Dec 2026): Resume carries on with the held task, it never needs the
            // task said again. A fresh screenshot turn goes to the brain.
            if let (Some(task), true) = (task, resumable) {
                let cut = if self.step_cut { CUT_NOTE } else { "" };
                self.resuming = Some(task.clone());
                self.command(format!("{cut}{CONTINUE_NOTE}{task}"), None).await;
                self.resuming = None;
            }
        }
        Ok(())
    }

    fn retire_generation(&mut self) {
        self.repeats.reset();
        self.active_command = None;
        self.review_observation = None;
        self.own_frames.clear();
        self.brain_step_from = None;
        self.instant_turn = false;
        self.audio_queue.clear();
        self.token.cancel();
        self.batch.reset();
        self.abort_batch = false;
        self.dialogue = None;
        self.speech = None;
        self.playback = None;
        self.token = CancellationToken::new();
        self.status.generation_id += 1;
    }

    fn report_error(&self, error: impl std::fmt::Display) {
        let _ = self.events.send(SessionEvent::Error(error.to_string()));
    }

    async fn pause_with_error(&mut self, error: impl std::fmt::Display) {
        self.report_error(error);
        let _ = self.interrupt(Paused).await;
    }

    async fn interrupt(&mut self, state: SessionState) -> Result<(), ControlError> {
        // A paused or edited task stays resumable; every other state ends it.
        let carried = if matches!(state, Paused | Editing) {
            self.task_text.take().or(self.paused_task.take())
        } else {
            self.task_text = None;
            None
        };
        self.paused_task = carried;
        self.retire_generation();
        self.status.scene_revision += 1;
        self.status.state = state;
        self.status.review_id = None;
        self.pending = None;
        self.status.observation_id = None;
        self.last = None;
        // FOUNDER-RULE Joel 19 Dec 2026: a drawing stays until he says clear (or Jarvis clears it); speaking again no longer wipes it.
        // FIX-CLASS drawing-wiped-on-next-utterance OWNER: control/owner.rs interrupt TEST: cargo test --test control_suite drawing_stays
        // Poll cancellation while releasing. An in-flight apply may still hold
        // the backend lock that release_all_inputs needs. A hidden HUD also
        // needs its paired restore before we present the new state.
        let job = self.job.take();
        let (drained, released, flushed) = tokio::join!(
            slow_step("last job", async move {
                match job {
                    Some(job) => Some(job.await.1),
                    None => None,
                }
            }),
            slow_step("release keys", self.desktop.release_all_inputs()),
            slow_step("stop sound", async {
                if let Some(audio) = &self.audio {
                    audio.flush_playback().await?;
                }
                Ok::<_, AudioError>(())
            })
        );
        let paused = matches!(state, Paused | Editing);
        self.step_cut = paused
            && (self.step_cut || matches!(&drained, Some(Completion::Submitted(..) | Completion::Annotated(..) | Completion::Rechecked(..))));
        if let Some(completion) = drained {
            let interrupted = if blocked(state) {
                ControlError::Blocked(state)
            } else {
                ModelError::Cancelled.into()
            };
            match completion {
                Completion::Proposed(reply, _)
                | Completion::Rechecked(reply, _)
                | Completion::Submitted(reply, _)
                | Completion::Annotated(reply, _, _) => {
                    self.respond(reply, Err(interrupted));
                }
                Completion::Prompt(reply, _) => {
                    if let Some(reply) = reply {
                        let _ = reply.send(Err(interrupted));
                    }
                }
                Completion::Observed(reply, _) => {
                    let _ = reply.send(Err(interrupted));
                }
            }
        }
        if let Err(error) = &released {
            self.report_error(error);
        }
        if let Err(error) = &flushed {
            self.report_error(error);
        }
        if (released.is_err() || flushed.is_err()) && state != Terminated {
            self.status.state = Paused;
        }
        // A replacement command draws Running in its cancellable capture job.
        if self.status.state != Running {
            self.present()
                .await
                .inspect_err(|error| self.report_error(error))?;
        }
        released?;
        flushed?;
        Ok(())
    }

    pub(super) fn present(&self) -> BoxFuture<'_, Result<(), OverlayError>> {
        self.overlay.present(self.scene())
    }

    fn scene(&self) -> Scene {
        let pill = match self.status.state {
            Ready => PillState::Ready,
            Listening => PillState::Listening,
            Running => PillState::Running,
            Paused => PillState::Paused,
            Editing => PillState::Editing,
            Reviewing => PillState::Reviewing(self.pending.as_ref().unwrap().prompt.clone()),
            Terminated => PillState::Terminated,
        };
        // The reference rectangle is only used by canvas shapes after a capture.
        let drawn = if self.shapes.is_empty() { None } else { self.drawn_bounds };
        let bounds = reference_bounds(drawn, self.last.as_ref().map(|o| o.bounds));
        Scene {
            revision: self.status.scene_revision,
            bounds,
            shapes: self.shapes.clone(),
            pill,
        }
    }

    async fn complete(&mut self, completion: Completion) {
        match completion {
            Completion::Prompt(reply, result) => {
                if let Ok(BrainInput::Text(text)) = &result {
                    let caps = self.desktop.capabilities();
                    let active = self.last.as_ref().and_then(|o| o.active_window.as_ref());
                    if caps.capture
                        && caps.input_injection
                        && let Some(update) = instant::parse_browser(text, active)
                    {
                        self.submit_instant(update, reply).await;
                        return;
                    }
                }
                if let Err(error) = &result {
                    self.pause_with_error(error).await;
                }
                let result = result.map(|input| self.open_brain(input));
                if let Some(reply) = reply {
                    let _ = reply.send(result);
                }
            }
            Completion::Proposed(reply, result) => {
                if let Err(error) = &result {
                    self.pause_with_error(error).await;
                }
                self.respond(
                    reply,
                    result.map(|()| self.nack("Awaiting confirmation on the desktop")),
                );
            }
            Completion::Rechecked(reply, result) => {
                if let Err(error) = &result {
                    self.report_error(error);
                }
                self.rechecked(reply, result).await;
            }
            Completion::Submitted(reply, result) => {
                if result.is_err() {
                    let _ = self.desktop.release_all_inputs().await;
                }
                let result = match result {
                    Err(ControlError::Desktop(DesktopError::StaleObservation(_))) => {
                        Ok(self.nack("Stale observation"))
                    }
                    result => result,
                };
                self.respond(reply, result);
            }
            Completion::Observed(reply, result) => {
                let _ = reply.send(result);
            }
            Completion::Annotated(reply, result, receipt) => {
                let result = result.map(|shapes| {
                    if shapes.len() > self.shapes.len() {
                        self.drawn_at = Some(Instant::now());
                        if crate::showme::active() {
                            self.showme_at = Some(Instant::now());
                            crate::showme::set_drawn(true);
                        }
                    }
                    if remember_for_undo(&mut self.undo, &self.shapes, &shapes) {
                        self.drawn_at = Some(Instant::now());
                    }
                    self.shapes = shapes;
                    if let Some(o) = &self.last {
                        self.drawn_bounds = Some(o.bounds);
                    }
                    self.status.scene_revision += 1;
                    receipt.unwrap_or_else(|| self.ack())
                });
                self.respond(reply, result);
            }
        }
    }

    fn context(&self, cancellation_token: CancellationToken) -> Ctx {
        Ctx {
            session_id: self.status.session_id.clone(),
            generation_id: self.status.generation_id,
            deadline: Instant::now() + self.config.model_timeout,
            cancellation_token,
        }
    }

    fn work(&self) -> Work {
        Work {
            ctx: self.context(self.token.child_token()),
            verify: self.models.verify.clone(),
            motor: self.models.motor.clone(),
            continuous: self.models.capabilities.continuous_motor,
            marker: None,
            desktop: self.desktop.clone(),
            overlay: self.overlay.clone(),
            capture_request: self.capture_request.clone(),
            last: self.last.clone(),
            batch: None,
            stale: self.frame_stale,
            loading: false,
        }
    }

    fn ack(&self) -> ResultMsg {
        let now = Instant::now();
        work::executed(
            Receipt {
                observation_id: self.status.observation_id.unwrap_or_default(),
                started_at: now,
                completed_at: now,
            },
            None,
        )
    }

    fn nack(&self, reason: &str) -> ResultMsg {
        ResultMsg::Nack {
            reason: reason.into(),
            current_generation: self.status.generation_id,
            current_revision: self.status.scene_revision,
        }
    }

    fn reject(
        &self,
        envelope: &Envelope,
        update: &Update,
    ) -> Option<Result<ResultMsg, ControlError>> {
        let status = &self.status;
        if envelope.session_id != status.session_id
            || envelope.generation_id != status.generation_id
        {
            return Some(Ok(self.nack("Stale session or generation")));
        }
        if envelope.scene_revision != status.scene_revision
            || matches!(update, Update::SceneDelta { base_revision, .. } if *base_revision != status.scene_revision)
        {
            return Some(Ok(self.nack("Stale scene revision")));
        }
        // Confirmation captures a fresh frame. The tool can still be cancelled
        // against its original frame, but no other action gets this exception.
        let cancels_reviewed = matches!(update, Update::Cancelled(_))
            && self.active_command.as_ref() == Some(&envelope.command_id)
            && envelope.observation_id == self.review_observation;
        // Typing, keys and waits planned on a frame that only Jarvis's own previous step changed go ahead:
        // they act where that step left the focus. Anything aimed at a spot on screen still needs a fresh look.
        let follows_own_step = matches!(
            update,
            Update::Ready(Action::Text(_) | Action::Key { .. } | Action::Wait(_))
        ) && envelope
            .observation_id
            .is_some_and(|id| self.own_frames.contains(&id));
        if envelope.observation_id.is_some()
            && envelope.observation_id != status.observation_id
            && !cancels_reviewed
            && !follows_own_step
        {
            return Some(Ok(self.nack("Stale observation")));
        }
        if blocked(status.state) && !matches!(update, Update::Ready(Action::Stop)) {
            return Some(Err(ControlError::Blocked(status.state)));
        }
        None
    }

    fn input_error(&self, update: &Update) -> Option<ControlError> {
        (!self.desktop.capabilities().input_injection && gate::acts_on_desktop(update)).then(|| {
            DesktopError::Unavailable(
                "Input control is not available on this desktop. It can be observed only".into(),
            )
            .into()
        })
    }

    async fn submit(&mut self, envelope: Envelope, update: Update, reply: Destination) {
        if let Some(rejected) = self.reject(&envelope, &update) {
            self.respond(reply, rejected);
            return;
        }
        if !self.desktop.capabilities().capture
            && !matches!(update, Update::Ready(Action::Stop) | Update::Cancelled(_))
        {
            self.respond(
                reply,
                Err(DesktopError::Unavailable("No display connected".into()).into()),
            );
            return;
        }
        // A capture-only desktop can be watched but not driven. This runs before
        // anything is proposed for review or handed to a motor or the launcher,
        // so no route to the desktop is left open, semantic actions included.
        if let Some(error) = self.input_error(&update) {
            self.respond(reply, Err(error));
            return;
        }
        // 1.6.24-draw FIX-CLASS show-me-must-not-act: "show me where to click" only draws.
        if crate::showme::active() && gate::acts_on_desktop(&update) {
            crate::testhook::log_always("showme_refused", gate::summary(&update));
            self.respond(reply, Ok(ResultMsg::Failed(crate::showme::REFUSED.into())));
            return;
        }
        self.status.next_seq += 1;
        if matches!(update, Update::Ready(Action::Stop) | Update::Cancelled(_)) {
            let state = if matches!(update, Update::Cancelled(_)) {
                Paused
            } else {
                Terminated
            };
            let result = self.interrupt(state).await.map(|_| self.ack());
            self.respond(reply, result);
            return;
        }
        let gate = gate::classify(
            &update,
            self.status.next_seq - 1,
            self.config.review_timeout,
        );
        if let Gate::Block(reason) = gate {
            self.respond(reply, Ok(ResultMsg::Failed(reason)));
            return;
        }
        if reply.command_id.is_some()
            && gate::acts_on_desktop(&update)
            && self.repeats.blocks(&update)
        {
            self.respond(
                reply,
                Ok(self.nack(
                    "Repeated identical desktop action blocked. Inspect the screen or try a different approach.",
                )),
            );
            return;
        }
        if let Gate::Review {
            deadline,
            review_id,
        } = gate
        {
            self.propose(update, reply, review_id, deadline);
            return;
        }
        self.execute(update, reply);
    }

    fn execute(&mut self, update: Update, reply: Destination) {
        let entering = self.status.state != Running;
        self.status.state = Running;
        if let Update::Ready(Action::Style(change)) = &update {
            self.restyle(reply, change.clone());
            return;
        }
        if let Some(changes) = canvas::changes(&update) {
            self.annotate(reply, changes, None);
            return;
        }
        let mut work = self.work();
        let instant = self.instant_turn;
        // 1.5.7 item 8: steps the brain wrote run back to back; only the real program does this.
        if !instant && reply.command_id.is_some() && crate::desktop::stream::batch_enabled() {
            work.batch = Some(self.batch.clone());
        }
        if instant || reply.command_id.is_none() {
            self.own_frames.clear();
            self.brain_step_from = None;
        } else {
            self.brain_step_from = Some(self.status.observation_id);
        }
        let scene = (entering || instant).then(|| self.scene());
        let ack = self.ack();
        self.active_command = reply.command_id.clone();
        self.job = Some(Box::pin(async move {
            let result = async {
                if let Some(scene) = scene {
                    work.wait(work.overlay.present(scene)).await?;
                }
                if matches!(update, Update::Begin(_) | Update::Delta(_)) {
                    return Ok(ack);
                }
                if instant {
                    let result = instant::execute(&mut work, update).await?;
                    // The foreground and scroll position may have changed.
                    work.last = None;
                    return Ok(result);
                }
                let feedback = reply.command_id.is_some()
                    && !matches!(update, Update::Ready(Action::Inspect { .. }));
                let may_skip = work.batch.is_some() && !batch::changes_window(&update);
                let was = work.last.as_ref().and_then(|o| o.active_window.clone());
                // 1.6.0: a step that opens a page or app waits for it to finish loading before Claude's next look.
                work.loading = batch::changes_window(&update);
                let result = work.execute(update).await?;
                // Verification already supplies the post-action observation.
                // Never label the pre-action frame as the Brain's next view.
                if feedback
                    && matches!(result, ResultMsg::Executed { .. })
                    && !(may_skip && work.try_skip_look(was.as_ref()).await)
                    && let Err(failure) = work.after().await
                {
                    return Ok(failure);
                }
                // 1.5.7 item 8: a step that ends the batch must leave Claude a real, current screenshot.
                if work.stale
                    && batch::stops_batch(&Ok(result.clone()))
                    && let Err(failure) = work.after().await
                {
                    return Ok(failure);
                }
                Ok(result)
            }
            .await;
            (work, Completion::Submitted(reply, result))
        }));
    }

    /// "Make the text red", "bigger": restyle the on-screen text. No screenshot, no Claude round trip.
    fn restyle(&mut self, reply: Destination, change: StyleChange) {
        let scene = self.scene();
        let mut work = self.work();
        self.active_command = reply.command_id.clone();
        self.job = Some(Box::pin(async move {
            let result = async {
                work.wait(work.overlay.style(change)).await?;
                Ok(scene.shapes)
            }
            .await;
            (work, Completion::Annotated(reply, result, None))
        }));
    }

    fn annotate(
        &mut self,
        reply: Destination,
        changes: Vec<OverlayShape>,
        receipt: Option<ResultMsg>,
    ) {
        if !changes.iter().all(canvas::valid) {
            self.respond(
                reply,
                Err(ControlError::InvalidRequest("Invalid canvas shape".into())),
            );
            return;
        }
        let mut scene = self.scene();
        scene.revision += 1;
        let clearing = changes.is_empty();
        if clearing {
            scene.shapes.clear();
        }
        // 1.6.0: edits change named objects already drawn; they are never kept as shapes themselves.
        let (edits, adds): (Vec<_>, Vec<_>) = changes.into_iter().partition(|c| matches!(c, OverlayShape::Edit(_)));
        let mut edits: Vec<_> = edits.into_iter().filter_map(|c| if let OverlayShape::Edit(e) = c { Some(*e) } else { None }).collect();
        // 1.6.26 (FIX-CLASS drawing-stacks-on-old-drawing): a new picture (draw without add:true) always replaces the old
        // one, in the same task too: round 50710167200 K20 showed Claude drawing the weather twice in one task, and a
        // same-task exception stacked both. OWNER: control/owner.rs annotate TEST: cargo test --lib draw_replaces_
        let fresh = edits.iter().any(|e| e.id == crate::overlay::svgart::FRESH_DRAWING);
        edits.retain(|e| e.id != crate::overlay::svgart::FRESH_DRAWING);
        if fresh {
            scene.shapes.retain(|s| !matches!(s, OverlayShape::Svg(_)));
            crate::testhook::log_always("svg_replace", "old drawing taken down for a new one");
        }
        if !edits.is_empty() {
            let missing = crate::overlay::svgart::apply_edits(&mut scene.shapes, &edits, |s| if let OverlayShape::Svg(o) = s { Some(o.as_mut()) } else { None });
            crate::testhook::log_always("svg_edit", format!("edits={} missing={}", edits.len(), missing.join(",")));
        }
        // A new object with a name already on screen replaces the old one (drawing "the sun" again).
        for add in &adds {
            if let OverlayShape::Svg(o) = add {
                scene.shapes.retain(|s| !matches!(s, OverlayShape::Svg(old) if old.id == o.id));
            }
        }
        scene.shapes.extend(adds);
        crate::overlay::svgart::words_on_top(&mut scene.shapes, |s| matches!(s, OverlayShape::Svg(o) if crate::overlay::svgart::has_words(o)));
        crate::overlay::svgart::set_summary(crate::overlay::svgart::summary(
            &scene.shapes.iter().filter_map(|s| if let OverlayShape::Svg(o) = s { Some(o.as_ref()) } else { None }).collect::<Vec<_>>(),
        ));
        let mut work = self.work();
        self.active_command = reply.command_id.clone();
        self.job = Some(Box::pin(async move {
            let result = async {
                if clearing {
                    // "Clear drawings" removes the reply text too.
                    work.wait(work.overlay.reply(String::new())).await?;
                }
                if !scene.shapes.is_empty() {
                    scene.bounds = work.before().await?.bounds;
                }
                work.wait(work.overlay.present(scene.clone())).await?;
                Ok(scene.shapes)
            }
            .await;
            (work, Completion::Annotated(reply, result, receipt))
        }));
    }
}

/// A step a new task waits for: over 300 ms is written to the test record by name.
pub(super) async fn slow_step<T>(name: &str, step: impl std::future::Future<Output = T>) -> T {
    let started = Instant::now();
    let out = step.await;
    let ms = started.elapsed().as_millis();
    if ms > 300 {
        crate::testhook::log_always("slow_step", &format!("{ms} ms {name}"));
    }
    out
}

/// Drawings are placed against the screen they were made on, else the last screenshot.
fn reference_bounds(drawn: Option<Rect>, last: Option<Rect>) -> Rect {
    drawn.or(last).unwrap_or(Rect { x: 0, y: 0, width: 1, height: 1 })
}

const UNDO_STEPS: usize = 8;

/// Keep what was on screen before a change. A clear empties the history. True when something was kept.
fn remember_for_undo(history: &mut Vec<Vec<OverlayShape>>, old: &[OverlayShape], new: &[OverlayShape]) -> bool {
    if new.is_empty() {
        history.clear();
        return false;
    }
    if new == old {
        return false;
    }
    if history.len() >= UNDO_STEPS {
        history.remove(0);
    }
    history.push(old.to_vec());
    true
}

#[cfg(test)]
mod undo_tests {
    use super::{OverlayShape, remember_for_undo};

    #[test]
    fn undo_goes_back_one_whole_drawing_and_never_restores_a_cleared_one() {
        let point = |x| OverlayShape::Point { at: crate::desktop::NormPoint { x, y: 0.5 } };
        let (mut history, first, both) = (Vec::new(), vec![point(0.1)], vec![point(0.1), point(0.2), point(0.3)]);
        assert!(remember_for_undo(&mut history, &[], &first));
        assert!(remember_for_undo(&mut history, &first, &both));
        assert!(!remember_for_undo(&mut history, &both, &both));
        assert_eq!(history.pop(), Some(first.clone()));
        assert!(!remember_for_undo(&mut history, &first, &[]));
        assert!(history.is_empty());
    }
}

#[cfg(test)]
mod bounds_tests {
    use super::{Rect, reference_bounds};

    #[test]
    fn a_drawing_keeps_its_screen_after_stop_wipes_the_screenshot() {
        let screen = Rect { x: 0, y: 0, width: 1920, height: 1080 };
        assert_eq!(reference_bounds(Some(screen), None), screen);
        assert_eq!(reference_bounds(None, Some(screen)), screen);
        assert_eq!(reference_bounds(None, None).width, 1);
    }
}
