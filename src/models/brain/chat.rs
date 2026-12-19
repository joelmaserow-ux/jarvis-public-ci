//! One request per user turn or completed group of tool results. A new client
//! owns its own history, so switching provider or thinking mode cannot mix turns.
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use futures::{FutureExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use super::{
    Brain, BrainEvent, BrainInput, Ctx, Input, ModelError, Output, ProfileConfig, anthropic, cli,
    media, tools,
    transport::{Events, Records, Transport, invalid_response, output},
};
use crate::control::Update;

/// Longest image edge sent to Claude. Larger frames are downscaled first.
// 1.5.6 (Joel 19 Dec 2026 6:13pm spec): long edge 1280 (his 1280-1568 range, low end for speed: more pixels = more image
// tokens = a slower Claude turn). Measure 1280 against 1568 in Suite K before going higher.
/// Said to Claude in place of a screenshot that would be identical to the one it already has.
const UNCHANGED_NOTE: &str = "The screen has not changed since your last screenshot (the same picture, so it is not sent again). Your last action had no visible effect yet, or the page is still loading. Look at the screenshot you already have; wait briefly or try something different.";
const IMAGE_LIMIT: u32 = 1280;
/// Jarvis 1.5.7 item 6: after this many crops in a row the next picture is the whole screen again (drift guard).
const MAX_CROPS_IN_ROW: u32 = 3;

/// JARVIS_NO_CROP=1 turns changed-region crops off (every picture is the whole screen, as in 1.5.6).
fn crop_enabled() -> bool {
    std::env::var("JARVIS_NO_CROP").map(|v| v.trim() != "1").unwrap_or(true)
}

/// The region to send instead of the whole frame, or None for the whole frame (on any doubt).
/// 1.5.8 item 11: the 64x36 grids come from the capture ring's thumbnails (made once, on the capture thread) instead of two
/// fresh grid passes over the two frames.
fn choose_crop(prev: Option<&Arc<image::RgbaImage>>, new: &Arc<image::RgbaImage>, force_full: bool, crops_in_row: u32) -> Option<crate::desktop::stream::CropRect> {
    if force_full || crops_in_row >= MAX_CROPS_IN_ROW {
        return None;
    }
    use crate::desktop::stream::{crop_between_thumbs, thumb_of};
    crop_between_thumbs(&thumb_of(prev?), &thumb_of(new))
}

/// 1.5.8 item 11: "nothing changed" when the exact hash matches, or (big frames only) the 64x36 thumbnails match: a blinking
/// caret or a clock tick in one cell is the same picture to Claude.
fn same_as_last(exact: bool, prev: Option<&Arc<image::RgbaImage>>, new: &Arc<image::RgbaImage>) -> bool {
    use crate::desktop::stream::thumb_of;
    exact || prev.is_some_and(|p| thumb_of(p).same_picture(&thumb_of(new)))
}
const DEFAULT_MODEL: &str = "claude-sonnet-5-5";

fn attach_image(turn: &mut Vec<Value>, data: String) -> Result<(), ModelError> {
    let last = turn.last_mut().ok_or_else(invalid_response)?;
    let part = json!({"type":"image","source":{
        "type":"base64","media_type":"image/jpeg","data":data
    }});
    if let Some(blocks) = last["content"].as_array_mut() {
        blocks.push(part);
    } else {
        let text = last["content"].take();
        last["content"] = json!([{"type":"text","text":text},part]);
    }
    Ok(())
}

/// Jarvis 1.5.2: words the user added are already queued for the brain (K9: never dropped when the task ends).
/// Jarvis 1.5.5 (FIX-CLASS addon-hidden-behind-screenshot, Suite K9 run 50452996418: 'Scroll down a bit more' queued
/// behind a screenshot was not seen, so Claude said Done and Jarvis stopped): screenshots queued ahead of the words are
/// taken out of the way (kept in `seen`, the caller keeps the newest) so the words behind them are found.
/// OWNER: brain/chat.rs TEST: cargo test --lib addon_
fn addon_waiting<S: futures::Stream<Item = BrainInput>>(mut input: std::pin::Pin<&mut futures::stream::Peekable<S>>, seen: &mut Vec<BrainInput>) -> bool {
    loop {
        if matches!(input.as_mut().peek().now_or_never(), Some(Some(BrainInput::Observation { .. }))) {
            if let Some(Some(item)) = input.as_mut().next().now_or_never() {
                seen.push(item);
                continue;
            }
        }
        return matches!(input.as_mut().peek().now_or_never(), Some(Some(BrainInput::Text(_))));
    }
}

/// What the brain reads when the user adds to the task it is already doing.
pub(crate) fn steer_note(lines: &[String]) -> String {
    format!(
        // 1.5.1 (Suite K run 50430265032 K9): 'Scroll down a bit more' said during the last step got "Done, both tabs are
        // scrolled" and no scroll: the note read as context. It now says the words still have to be carried out.
        "While you were working the user added (apply it to THIS task from your next step; do not start over). These words are NOT done yet: carry them out with actions before you finish, then say what you did: {}",
        lines.join(" / ")
    )
}

pub(crate) fn front_window_note(window: &crate::desktop::WindowInfo) -> String {
    let title: String = window.title.chars().take(120).collect();
    match &window.app {
        Some(app) => format!("Window in front now: {title} ({app})"),
        None => format!("Window in front now: {title}"),
    }
}

fn attach_text(turn: &mut [Value], text: &str) -> Result<(), ModelError> {
    let last = turn.last_mut().ok_or_else(invalid_response)?;
    let part = json!({"type":"text","text":text});
    if let Some(blocks) = last["content"].as_array_mut() {
        blocks.push(part);
    } else {
        let old = last["content"].take();
        last["content"] = json!([{"type":"text","text":old},part]);
    }
    Ok(())
}

fn prune_images(messages: &mut [Value]) {
    const OMITTED: &str = "[prior screenshot omitted]";
    for message in messages {
        if let Some(Value::Array(blocks)) = message.get_mut("content") {
            let before = blocks.len();
            blocks.retain(|part| part["type"] != "image");
            if blocks.len() < before && blocks.is_empty() {
                blocks.push(json!({"type":"text","text":OMITTED}));
            }
        }
    }
}

#[derive(Clone)]
pub(super) struct Chat {
    /// None when the brain is Claude Code (`cli`).
    transport: Option<Transport>,
    cli: Option<Arc<cli::CliBrain>>,
    model: String,
    transcripts: Arc<TranscriptStore>,
}

#[derive(Default)]
struct TranscriptStore {
    sessions: Mutex<HashMap<String, Arc<Mutex<Transcript>>>>,
}

#[derive(Default)]
struct Transcript {
    messages: Vec<Value>,
    pending: Vec<Call>,
    results: Vec<Value>,
    scene: tools::Scene,
    seq: u64,
    generation: Option<u64>,
    completed: usize,
    /// Jarvis 1.5.0 (Joel 19 Dec 2026: results faster): the task ends when these actions have run, with no second
    /// round trip to Claude, but only when every one executed cleanly.
    finish_after: bool,
    failed: bool,
    /// Jarvis 1.5.2: Claude has said the task is done; the input loop sends Finished unless words the user added
    /// are already waiting (Suite K9 run 50435408343: an add-on that landed while the last reply streamed was lost).
    finish_due: bool,
    /// 1.5.6: (generation, exact frame hash) of the last screenshot Claude was given in this task.
    last_image: Option<(u64, u64)>,
    /// 1.5.7: the full frame Claude's picture is measured against (new pictures are compared with it).
    last_frame: Option<Arc<image::RgbaImage>>,
    /// 1.5.7: the picture Claude last saw was a crop; its points are fractions of this crop.
    crop: Option<super::crop::CropMap>,
    crops_in_row: u32,
    /// 1.5.7: the next picture must be the whole screen (Claude asked to inspect).
    want_full: bool,
    /// 1.5.7: id of the window in front in the last picture sent; a change means a whole frame.
    last_window: Option<String>,
}

#[derive(Default)]
pub(super) struct Reply {
    pub text: String,
    pub calls: BTreeMap<u64, Call>,
    /// Jarvis 1.5.0: Claude marked these actions as completing the task (no look at the result needed).
    pub finish: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Call {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

impl Call {
    pub fn args(&self) -> Result<Value, ModelError> {
        serde_json::from_str(&self.arguments).map_err(|_| invalid_response())
    }
}

impl Transcript {
    fn enter(&mut self, generation: u64) -> Result<(), ModelError> {
        if self
            .generation
            .is_some_and(|previous| previous > generation)
        {
            return Err(ModelError::Cancelled);
        }
        if self.generation != Some(generation) {
            // A takeover invalidates unanswered tools. Never replay half a tool exchange.
            self.messages.truncate(self.completed);
            self.pending.clear();
            self.results.clear();
            self.generation = Some(generation);
            self.scene.observation_id = None;
            self.scene.revision = 0;
        }
        Ok(())
    }

    fn tool_results(
        &mut self,
        id: String,
        result: Value,
    ) -> Result<Option<Vec<Value>>, ModelError> {
        let next = self
            .pending
            .get(self.results.len())
            .filter(|call| call.id == id)
            .ok_or_else(|| ModelError::Protocol("Unexpected tool result".into()))?;
        if !matches!(result["status"].as_str(), Some("executed" | "verified")) || ["Contradicted", "Uncertain"].iter().any(|bad| result["verdict"].to_string().contains(bad)) {
            self.failed = true;
        }
        let answer =
            json!({"type":"tool_result","tool_use_id":next.id,"content":result.to_string()});
        if self.results.len() + 1 < self.pending.len() {
            self.results.push(answer);
            return Ok(None);
        }
        let mut answers = self.results.clone();
        answers.push(answer);
        answers = vec![json!({"role":"user","content":answers})];
        Ok(Some(answers))
    }
}

impl Chat {
    pub(super) fn new(profile: &ProfileConfig, api_key: Option<&str>) -> Result<Self, ModelError> {
        if profile.adapter != "anthropic" {
            return Err(ModelError::Config("Unknown brain adapter".into()));
        }
        let transport = Transport::new(profile.endpoint_url()?, api_key, "x-api-key")?;
        Ok(Self {
            transport: Some(transport),
            cli: None,
            model: profile.model.as_deref().unwrap_or(DEFAULT_MODEL).to_owned(),
            transcripts: Arc::default(),
        })
    }

    /// The brain on the person's own Claude subscription (`claude -p`).
    pub(super) fn cli(profile: &ProfileConfig) -> Result<Self, ModelError> {
        Ok(Self {
            transport: None,
            cli: Some(Arc::new(cli::CliBrain::new(profile.model.as_deref())?)),
            model: String::new(),
            transcripts: Arc::default(),
        })
    }

    async fn complete(
        &self,
        _ctx: &Ctx,
        messages: &[Value],
        turn: &[Value],
        events: &Events<BrainEvent>,
    ) -> Result<Reply, ModelError> {
        if self.cli.is_some() {
            return Err(ModelError::Config("Claude Code turns go through respond_cli".into()));
        }
        let transport = self.transport.as_ref().ok_or_else(|| ModelError::Config("No brain transport".into()))?;
        let payload = json!({
            "model":self.model, "stream":true,
            "messages":messages.iter().chain(turn).collect::<Vec<_>>(),
        });
        let request = anthropic::request(transport, payload);
        let mut records = Records::send(request).await?;
        let mut reply = Reply::default();
        while let Some(record) = records.next().await? {
            let offset = reply.text.len();
            let complete = anthropic::absorb(&mut reply, &record)?;
            if reply.text.len() > offset {
                events
                    .emit(BrainEvent::TextDelta(reply.text[offset..].to_owned()))
                    .await?;
            }
            if complete {
                return Ok(reply);
            }
        }
        if records.done && (!reply.text.is_empty() || !reply.calls.is_empty()) {
            return Ok(reply);
        }
        Err(ModelError::Protocol(
            "Chat stream ended before completion".into(),
        ))
    }

    async fn respond(
        &self,
        ctx: &Ctx,
        history: &mut Transcript,
        turn: Vec<Value>,
        scene: tools::Scene,
        has_new_image: bool,
        events: &Events<BrainEvent>,
    ) -> Result<(), ModelError> {
        if let Some(cli) = self.cli.clone() {
            return Self::respond_cli(&cli, ctx, history, turn, scene, events).await;
        }
        let pruned = has_new_image.then(|| {
            let mut messages = history.messages.clone();
            prune_images(&mut messages);
            messages
        });
        let reply = self
            .complete(
                ctx,
                pruned.as_deref().unwrap_or(&history.messages),
                &turn,
                events,
            )
            .await?;
        let assistant = anthropic::assistant(&reply)?;
        // Validate the whole batch before publishing any action. Indices, not
        // network fragment order, define the serialized command order.
        let calls: Vec<Call> = reply.calls.into_values().collect();
        let mut updates = Vec::<Update>::new();
        for (index, call) in calls.iter().enumerate() {
            if call.id.is_empty() || calls[..index].iter().any(|prior| prior.id == call.id) {
                return Err(invalid_response());
            }
            updates.push(tools::update(&call.name, call.args()?)?);
        }
        history.scene = scene;
        if let Some(pruned) = pruned {
            history.messages = pruned;
        }
        history.messages.extend(turn);
        history.messages.push(assistant);
        history.pending = calls;
        history.results.clear();
        if history.pending.is_empty() {
            history.completed = history.messages.len();
            history.finish_due = true;
        } else {
            for (call, update) in history.pending.iter().zip(updates) {
                events
                    .emit(
                        history
                            .scene
                            .event(ctx, &mut history.seq, call.id.clone(), update),
                    )
                    .await?;
            }
            // 1.5.7: end-of-reply marker, as on the Claude Code path.
            events.emit(BrainEvent::TextDelta(String::new())).await?;
        }
        Ok(())
    }
}

impl Chat {
    /// Jarvis 1.4.0 (Joel 18 Dec 2026 11:12pm: "the tasks that need Claude are under 1.5 seconds or around
    /// that"): each action is published the moment Claude has finished writing it, while the rest of the
    /// reply is still streaming, instead of after the whole reply. Each call is validated on its own before
    /// it goes out; a later bad call ends the task with an error after the earlier ones ran, exactly as if it
    /// had come in the next reply. Tool results cannot race the stream: the input loop reads them only after
    /// this returns, when `pending` holds every call.
    async fn respond_cli(
        cli: &cli::CliBrain,
        ctx: &Ctx,
        history: &mut Transcript,
        turn: Vec<Value>,
        scene: tools::Scene,
        events: &Events<BrainEvent>,
    ) -> Result<(), ModelError> {
        history.scene = scene;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Call>();
        // 1.5.7 item 8: the stream also says when the reply's list of calls has closed, so the control layer knows no
        // further step follows without waiting for the rest of the reply (the "say" words).
        let (end_tx, mut end_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let ask = cli.complete_with_end(&ctx.session_id, ctx.generation_id, &turn, tx, end_tx);
        let mut published: Vec<Call> = Vec::new();
        // 1.5.7 item 6: when Claude's picture was a crop its points are fractions of the crop; they become screen fractions here.
        let crop = history.crop;
        let mut asked_to_inspect = false;
        let publish = async {
            // None in the queue is the end-of-calls signal, kept in order behind the calls sent before it.
            let mut queue: std::collections::VecDeque<Option<Call>> = std::collections::VecDeque::new();
            loop {
                let item = match queue.pop_front() {
                    Some(item) => item,
                    None => tokio::select! {
                        biased;
                        call = rx.recv() => match call {
                            Some(call) => Some(call),
                            None => break,
                        },
                        Some(()) = end_rx.recv() => {
                            while let Ok(call) = rx.try_recv() {
                                queue.push_back(Some(call));
                            }
                            queue.push_back(None);
                            continue;
                        }
                    },
                };
                let Some(call) = item else {
                    events.emit(BrainEvent::TextDelta(String::new())).await?;
                    continue;
                };
                if call.id.is_empty() || published.iter().any(|prior| prior.id == call.id) {
                    return Err(invalid_response());
                }
                let mut args = call.args()?;
                if let Some(map) = &crop {
                    super::crop::to_screen(map, &mut args);
                }
                asked_to_inspect |= call.name == "inspect";
                let update = tools::update(&call.name, args)?;
                events
                    .emit(history.scene.event(ctx, &mut history.seq, call.id.clone(), update))
                    .await?;
                published.push(call);
            }
            Ok::<(), ModelError>(())
        };
        let (reply, sent) = tokio::join!(ask, publish);
        let reply = reply?;
        sent?;
        if asked_to_inspect {
            history.want_full = true;
        }
        // End-of-reply marker (empty text): every step of this reply has been sent, in order, to the control layer.
        events.emit(BrainEvent::TextDelta(String::new())).await?;
        let assistant = anthropic::assistant(&reply)?;
        // Claude Code keeps its own context; this copy is bookkeeping only, so old screenshots are dropped.
        prune_images(&mut history.messages);
        history.messages.extend(turn);
        history.messages.push(assistant);
        history.finish_after = reply.finish && !published.is_empty();
        history.failed = false;
        history.pending = published;
        history.results.clear();
        if !reply.text.is_empty() {
            events.emit(BrainEvent::TextDelta(reply.text.clone())).await?;
        }
        if history.pending.is_empty() {
            history.completed = history.messages.len();
            history.finish_due = true;
        }
        Ok(())
    }
}

impl Brain for Chat {
    fn open(&self, ctx: Ctx, input: Input<BrainInput>) -> Output<BrainEvent> {
        let client = self.clone();
        output(ctx.clone(), move |events| async move {
            // Jarvis 1.5.1: listening has begun, so the one warm Claude Code process is made ready now.
            if let Some(cli) = &client.cli {
                cli.prewarm();
            }
            let session = client
                .transcripts
                .sessions
                .lock()
                .await
                .entry(ctx.session_id.clone())
                .or_default()
                .clone();
            let mut input = Box::pin(input.peekable());
            let mut screen = None;
            let mut steer: Vec<String> = Vec::new();
            // FIX-CLASS addon-lost-at-task-end (1.5.2, Suite K9 run 50435408343; FOUNDER-RULE Joel 18 Dec 2026 9:26pm: "I might
            // even add something to the job for it to do after and I don't want that to mean that it stops"): when Claude
            // finishes while words the user added are already waiting, the task does not end; those words are its next
            // step, marked not done yet. OWNER: brain/chat.rs TEST: cargo test --lib addon_
            let mut carry = false;
            while let Some(item) = input.next().await {
                let mut history = session.lock().await;
                history.enter(ctx.generation_id)?;
                let mut turn = match item {
                    BrainInput::Observation {
                        observation,
                        scene_revision,
                    } => {
                        screen = Some((observation, scene_revision));
                        continue;
                    }
                    BrainInput::Text(text) => {
                        // Steering (Skydive parity #1, FOUNDER-RULE Joel 18 Dec 2026 9:51am: a running task
                        // only stops when he says so): words that arrive while tool calls are still out join
                        // the RUNNING task with the next tool results, never a new task.
                        if !history.pending.is_empty() {
                            steer.push(text);
                            continue;
                        }
                        let text = if std::mem::take(&mut carry) { steer_note(&[text]) } else { text };
                        vec![json!({"role":"user","content":text})]
                    }
                    BrainInput::ToolResult { command_id, result } => {
                        let Some(answers) = history.tool_results(
                command_id,
                            media::tool_result(result),
                        )?
                        else {
                            continue;
                        };
                        let mut answers = answers;
                        // FIX-CLASS task-waits-for-a-look-it-does-not-need (7b5c0, 19 Dec 2026; FOUNDER-RULE Joel 19 Dec 2026:
                        // "results done faster"): a reply marked final ends here once its actions ran cleanly and nothing
                        // new was said; any failure, or words added meanwhile, goes back to Claude as before.
                        // OWNER: brain/chat.rs TEST: cargo test --lib final_
                        if history.finish_after && !history.failed && steer.is_empty() {
                            history.finish_after = false;
                            history.pending.clear();
                            history.results.clear();
                            history.messages.extend(answers);
                            history.completed = history.messages.len();
                            let mut seen = Vec::new();
                            let waiting = addon_waiting(input.as_mut(), &mut seen);
                            if let Some(BrainInput::Observation { observation, scene_revision }) = seen.pop() {
                                screen = Some((observation, scene_revision));
                            }
                            if waiting {
                                carry = true;
                            } else {
                                events.emit(BrainEvent::Finished).await?;
                            }
                            continue;
                        }
                        history.finish_after = false;
                        if !steer.is_empty() {
                            attach_text(&mut answers, &steer_note(&steer))?;
                            steer.clear();
                        }
                        answers
                    }
                    BrainInput::Audio(_) => {
                        return Err(ModelError::Config(
                            "Transcribe audio before sending it to a chat model".into(),
                        ));
                    }
                };
                // A ready observation may follow its prompt. Prefer the last
                // preceding one and never wait on the next capture.
                // 1.5.7 item 8: a batch of steps queues one observation behind each result; the newest one is what the
                // screen looks like now, so every ready observation is taken and the last one wins.
                while let Some(Some(BrainInput::Observation { .. })) = input.as_mut().peek().now_or_never()
                    && let Some(BrainInput::Observation {
                        observation,
                        scene_revision,
                    }) = input.next().await
                {
                    screen = Some((observation, scene_revision));
                }
                let mut scene = history.scene;
                let mut has_new_image = screen.is_some();
                if let Some((o, revision)) = screen.take() {
                    // 0.3.8 follow-the-window (Joel 18 Dec 2026: "message this person" in Discord went back to
                    // Instagram): every screenshot names the window that is in front right now.
                    if let Some(window) = &o.active_window {
                        attach_text(&mut turn, &front_window_note(window))?;
                    }
                    scene.observation_id = Some(o.observation_id);
                    scene.revision = revision;
                    // FIX-CLASS unchanged-frame-resent (1.5.6, Joel 19 Dec 2026 6:13pm: "Unchanged = nothing sent"): a frame
                    // byte-identical to the one Claude already has in this task is not sent again; Claude is told so in
                    // words. A new task (new generation) always gets its first screenshot. OWNER: brain/chat.rs
                    // TEST: cargo test --lib unchanged_frame_
                    let hash = crate::desktop::stream::exact_hash(&o.frame);
                    let same_task = matches!(history.last_image, Some((g, _)) if g == ctx.generation_id);
                    let exact = history.last_image == Some((ctx.generation_id, hash));
                    if same_task && history.crop.is_none() && same_as_last(exact, history.last_frame.as_ref(), &o.frame) {
                        has_new_image = false;
                        crate::testhook::log_always("frame_skipped", "unchanged");
                        attach_text(&mut turn, UNCHANGED_NOTE)?;
                    } else {
                        // 1.5.7 item 6: a small change goes as a crop of just that part. Whole frame on any doubt: a new task,
                        // the window in front changed, the last step failed, Claude asked to inspect, or 3 crops ran in a row.
                        let window = o.active_window.as_ref().map(|w| w.id.clone());
                        let force_full = !crop_enabled()
                            || !same_task
                            || history.want_full
                            || history.failed
                            || window != history.last_window;
                        let prev = history.last_frame.clone();
                        let rect = choose_crop(prev.as_ref(), &o.frame, force_full, history.crops_in_row);
                        history.last_image = Some((ctx.generation_id, hash));
                        history.last_frame = Some(o.frame.clone());
                        history.last_window = window;
                        history.want_full = false;
                        let image = match rect {
                            Some(rect) => {
                                let map = super::crop::CropMap { rect, full_w: o.frame.width(), full_h: o.frame.height() };
                                crate::testhook::log_always("frame_crop", format!("{}x{}+{}+{} of {}x{}", rect.w, rect.h, rect.x, rect.y, map.full_w, map.full_h));
                                let piece = Arc::new(crate::desktop::stream::crop_image(&o.frame, rect));
                                match media::jpeg(piece, IMAGE_LIMIT).await {
                                    Ok(image) => {
                                        attach_text(&mut turn, &map.note())?;
                                        history.crop = Some(map);
                                        history.crops_in_row += 1;
                                        image
                                    }
                                    // Any trouble with the crop: the whole frame, as before.
                                    Err(_) => {
                                        history.crop = None;
                                        history.crops_in_row = 0;
                                        media::jpeg(o.frame, IMAGE_LIMIT).await?
                                    }
                                }
                            }
                            None => {
                                history.crop = None;
                                history.crops_in_row = 0;
                                media::jpeg(o.frame, IMAGE_LIMIT).await?
                            }
                        };
                        attach_image(&mut turn, image)?;
                    }
                }
                client
                    .respond(&ctx, &mut history, turn, scene, has_new_image, &events)
                    .await?;
                if std::mem::take(&mut history.finish_due) {
                    let mut seen = Vec::new();
                    let waiting = addon_waiting(input.as_mut(), &mut seen);
                    if let Some(BrainInput::Observation { observation, scene_revision }) = seen.pop() {
                        screen = Some((observation, scene_revision));
                    }
                    if waiting {
                        carry = true;
                    } else {
                        events.emit(BrainEvent::Finished).await?;
                    }
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod steer_tests {
    #[test]
    fn addon_waiting_sees_queued_words_only() {
        use futures::StreamExt;
        let mut words = Box::pin(futures::stream::iter(vec![super::BrainInput::Text("scroll down a bit more".into())]).peekable());
        let mut seen = Vec::new();
        assert!(super::addon_waiting(words.as_mut(), &mut seen), "queued add-on must keep the task open");
        let mut none = Box::pin(futures::stream::pending::<super::BrainInput>().peekable());
        assert!(!super::addon_waiting(none.as_mut(), &mut seen));
    }
    use super::*;

    // Skydive parity #1: words added mid-task ride along with the next tool results, not as a new task.
    #[test]
    fn steer_text_joins_the_tool_result_turn() {
        let mut turn = vec![json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"a","content":"ok"}]})];
        attach_text(&mut turn, &steer_note(&["use Discord".into(), "not Instagram".into()])).unwrap();
        let blocks = turn[0]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["type"], "tool_result");
        let text = blocks[1]["text"].as_str().unwrap();
        assert!(text.contains("THIS task") && text.contains("use Discord / not Instagram"));
    }

    // 0.3.8 follow-the-window carried into Rust: the brain is told which app is in front on every screenshot.
    #[test]
    fn each_screenshot_names_the_window_in_front() {
        let w = crate::desktop::WindowInfo { id: "1".into(), title: "#general - Discord".into(), app: Some("Discord.exe".into()), bounds: None };
        assert_eq!(front_window_note(&w), "Window in front now: #general - Discord (Discord.exe)");
    }
}

#[cfg(test)]
mod final_tests {
    use super::*;

    fn pending(t: &mut Transcript, ids: &[&str]) {
        t.pending = ids.iter().map(|i| Call { id: (*i).into(), name: "key".into(), arguments: "{}".into() }).collect();
    }

    #[test]
    fn final_clean_results_leave_the_task_free_to_end_and_a_failure_does_not() {
        let mut t = Transcript::default();
        pending(&mut t, &["a", "b"]);
        assert!(t.tool_results("a".into(), json!({"status":"executed"})).unwrap().is_none());
        assert!(t.tool_results("b".into(), json!({"status":"verified","verdict":"ok"})).unwrap().is_some());
        assert!(!t.failed);
        // Planted: one failed action means Claude must look again.
        let mut bad = Transcript::default();
        pending(&mut bad, &["a", "b"]);
        bad.tool_results("a".into(), json!({"status":"failed","reason":"no window"})).unwrap();
        bad.tool_results("b".into(), json!({"status":"executed"})).unwrap();
        assert!(bad.failed);
        let mut unsure = Transcript::default();
        pending(&mut unsure, &["a"]);
        unsure.tool_results("a".into(), json!({"status":"verified","verdict":{"Uncertain":{"reason":"page not loaded"}}})).unwrap();
        assert!(unsure.failed, "an uncertain verification goes back to Claude");
    }

    #[test]
    fn final_is_read_from_the_reply_only_when_claude_wrote_it() {
        assert!(cli::parse_reply(r#"{"calls":[{"name":"stop","args":{}}],"say":"ok","final":true}"#).finish);
        assert!(!cli::parse_reply(r#"{"calls":[{"name":"stop","args":{}}],"say":"ok"}"#).finish);
        assert!(!cli::parse_reply("just words").finish);
    }
}

#[cfg(test)]
mod unchanged_frame_tests {
    #[test]
    fn unchanged_frame_note_says_nothing_was_sent_again() {
        assert!(super::UNCHANGED_NOTE.contains("not sent again"));
    }
}

#[cfg(test)]
mod crop_choice_tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    fn frames() -> (Arc<RgbaImage>, Arc<RgbaImage>) {
        let a = RgbaImage::from_pixel(1920, 1080, Rgba([30, 30, 30, 255]));
        let mut b = a.clone();
        for x in 600..700 {
            for y in 300..360 {
                b.put_pixel(x, y, Rgba([250, 250, 250, 255]));
            }
        }
        (Arc::new(a), Arc::new(b))
    }

    #[test]
    fn a_small_change_is_a_crop_and_every_doubt_is_the_whole_frame() {
        let (a, b) = frames();
        let rect = choose_crop(Some(&a), &b, false, 0).expect("small change: crop");
        assert!(rect.w < 1920 / 2 && rect.h < 1080 / 2);
        // doubt: first look of a task, forced whole (failed step, inspect, window change), three crops already, unchanged
        assert_eq!(choose_crop(None, &b, false, 0), None);
        assert_eq!(choose_crop(Some(&a), &b, true, 0), None);
        assert_eq!(choose_crop(Some(&a), &b, false, MAX_CROPS_IN_ROW), None);
        assert_eq!(choose_crop(Some(&a), &a, false, 0), None);
        assert!(choose_crop(Some(&a), &b, false, MAX_CROPS_IN_ROW - 1).is_some());
    }

    #[test]
    fn unchanged_by_hash_or_by_thumbnail_on_big_frames_only() {
        let (a, b) = frames();
        // a different big picture is not "the same"; the same Arc and an exact hash match are
        assert!(!same_as_last(false, Some(&a), &b));
        assert!(same_as_last(false, Some(&a), &a));
        assert!(same_as_last(true, None, &b));
        // a one-pixel-wide caret change inside one cell leaves the 64x36 picture unchanged on a big frame
        let mut c = (*a).clone();
        c.put_pixel(10, 10, image::Rgba([31, 30, 30, 255]));
        assert!(same_as_last(false, Some(&a), &Arc::new(c)));
        // tiny frames never use the coarse match
        let t1 = Arc::new(RgbaImage::from_pixel(40, 40, image::Rgba([1, 1, 1, 255])));
        let mut t2 = (*t1).clone();
        t2.put_pixel(3, 3, image::Rgba([9, 9, 9, 255]));
        assert!(!same_as_last(false, Some(&t1), &Arc::new(t2)));
    }
}
