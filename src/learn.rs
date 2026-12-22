//! Jarvis 1.6.24 (Joel 20 Dec 2026 picks 18, 19, 20, 21, 31):
//! * 18 remembered steps: a Claude task that finishes cleanly keeps its steps; the same words again replay them on the
//!   laptop with no Claude turn. A step that fails hands the task to Claude as before.
//! * 19 "watch me": Jarvis notes the person's own clicks (where, in which window) until "done"; "remember this as
//!   <name>" saves them as a routine and "<name>" asks Claude to repeat them. Typed text is never kept (passwords).
//! * 20 speed log: any task over 4 s is sent to Alan (the existing upload endpoint), with no step from Joel.
//! * 21 its own window (Joel 20 Dec 2026 11:14pm): a web job expected to take over 3 s runs in Jarvis's own Chrome window,
//!   brought to the front as it starts so he can watch; he can minimise it or switch apps and it carries on there, with
//!   a label on the pill saying which tab it is in.
//! * 31 tasks from his phone: Alan queues a task from Joel's Discord message; the laptop picks it up within ~10 s.
//! Pure parts are tested here; the app wires them in voice_app.rs and control/work.rs.

use std::{
    collections::BTreeMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use serde::{Deserialize, Serialize};

use crate::control::{Action, Update};

// ---------------------------------------------------------------- 18: remembered steps

/// Longest list worth replaying; longer tasks go to Claude every time.
pub const MAX_STEPS: usize = 30;

/// Words whose result changes from day to day: never replayed from memory.
const LIVE_WORDS: &[&str] = &[
    "today", "tomorrow", "yesterday", "latest", "new ", "news", "weather", "now", "current", "price", "draw", "write",
    "reply", "summar", "read ", "what", "who", "why", "how", "when", "where", "which", "tell me", "message", "email",
    "text ", "send", "remind", "again", "undo", "copied", "clipboard", "this", "that",
];

/// The key a task is remembered under: lowercase words only.
pub fn key(text: &str) -> String {
    crate::voice::phrase::norm(text)
}

/// True when a task's words describe the same steps every time (open X, go to Y, set up Z).
pub fn worth_remembering(text: &str) -> bool {
    let k = format!("{} ", key(text));
    let words = k.split_whitespace().count();
    (2..=14).contains(&words) && !LIVE_WORDS.iter().any(|w| k.contains(w))
}

#[derive(Default)]
struct Rec {
    key: String,
    steps: Vec<Update>,
    tainted: bool,
}

static REC: Mutex<Option<Rec>> = Mutex::new(None);
static REPLAYING: AtomicBool = AtomicBool::new(false);
static MEMORY: Mutex<Option<BTreeMap<String, Vec<Update>>>> = Mutex::new(None);

/// A step worth keeping for a replay: real input on the desktop. Looks and waits for Claude's thinking are dropped.
pub fn keep(update: &Update) -> Option<bool> {
    match update {
        Update::Ready(Action::Move { .. } | Action::Click { .. } | Action::Drag { .. } | Action::Scroll { .. }) => Some(true),
        Update::Ready(Action::Key { .. } | Action::Text(_)) => Some(true),
        Update::Ready(Action::Inspect { .. } | Action::Wait(_)) | Update::Begin(_) | Update::Delta(_) => Some(false),
        Update::SemanticAction { intent, .. } if intent == "open_url" => Some(true),
        // Drawings, styles, reviews and anything else: the task is not replayed.
        _ => None,
    }
}

/// Start keeping the steps of a Claude task (only for words that mean the same steps every time).
pub fn begin(text: &str) {
    let mut rec = REC.lock().unwrap_or_else(|e| e.into_inner());
    *rec = worth_remembering(text).then(|| Rec { key: key(text), ..Rec::default() });
}

/// Called for every step the laptop carries out.
pub fn note(update: &Update) {
    if REPLAYING.load(Ordering::SeqCst) {
        return;
    }
    let mut rec = REC.lock().unwrap_or_else(|e| e.into_inner());
    let Some(r) = rec.as_mut() else { return };
    match keep(update) {
        Some(true) => r.steps.push(update.clone()),
        Some(false) => {}
        None => r.tainted = true,
    }
}

/// A step ran in Jarvis's own browser window (not replayable on the desktop).
pub fn taint() {
    if let Some(r) = REC.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        r.tainted = true;
    }
}

/// The task finished. `ok`: it ended by itself with no stop, error or failed step.
pub fn finish(ok: bool) {
    let Some(r) = REC.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    if !ok || r.tainted || r.steps.is_empty() || r.steps.len() > MAX_STEPS {
        return;
    }
    let mut guard = MEMORY.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(|| crate::schedule::load("steps.json"));
    map.insert(r.key, r.steps);
    crate::schedule::save("steps.json", map);
}

/// The remembered steps for these words, if any.
pub fn recall(text: &str) -> Option<Vec<Update>> {
    if !worth_remembering(text) {
        return None;
    }
    let mut guard = MEMORY.lock().unwrap_or_else(|e| e.into_inner());
    guard.get_or_insert_with(|| crate::schedule::load("steps.json")).get(&key(text)).cloned()
}

/// Forget the steps for these words (a replay that failed).
pub fn forget(text: &str) {
    let mut guard = MEMORY.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(|| crate::schedule::load("steps.json"));
    if map.remove(&key(text)).is_some() {
        crate::schedule::save("steps.json", map);
    }
}

pub fn set_replaying(on: bool) {
    REPLAYING.store(on, Ordering::SeqCst);
}

/// How a replay ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Replayed {
    Done,
    /// He said something else or stopped it: the old words are not sent again.
    Interrupted,
    /// A step was refused, not confirmed or failed: Claude does the task.
    Failed(String),
}

/// Run remembered steps through the control path Claude's steps use.
/// FIX-CLASS fast-done-unchecked (1.6.48, K1 ten times on Windows 22 Dec 2026): the steps ran against the screenshot of the task before. Once
/// that had aged out every key was refused ("Stale observation"), no key was pressed, each refusal counted as done, and Jarvis said "the
/// recipe is on screen, sir". Now a replay starts with a fresh look, a refused step is a failure, and keys that move the focus get time to land.
/// OWNER: learn.rs TEST: cargo test --test control_suite a_replay_
pub async fn run_steps(control: &crate::control::ControlHandle, steps: Vec<Update>) -> Replayed {
    use crate::control::{Envelope, ResultMsg};
    use crate::models::Verdict;
    use std::time::Duration;
    // The session's generation when the replay began: a new one means other words or a stop took over.
    let mut generation = None;
    let look = Update::Ready(Action::Inspect { target: None });
    for (i, update) in std::iter::once(look).chain(steps).enumerate() {
        let Ok(status) = control.status().await else { return Replayed::Failed("no session".into()) };
        if !crate::assist::same_generation(&mut generation, status.generation_id) {
            return Replayed::Interrupted;
        }
        // A step that opens a page, switches tabs or opens the find bar gets a moment before the next one.
        let pause = match &update {
            Update::Ready(Action::Inspect { .. }) => 0,
            Update::Ready(Action::Key { chord }) => crate::commands::exec::settle_after(&chord.join("+")).max(120),
            _ => 120,
        };
        let envelope = Envelope {
            session_id: status.session_id,
            generation_id: status.generation_id,
            seq: status.next_seq,
            command_id: format!("replay-{i}"),
            observation_id: None,
            scene_revision: status.scene_revision,
        };
        let refused = match control.submit(envelope, update).await {
            Ok(ResultMsg::Executed { .. }) => None,
            Ok(ResultMsg::Verified(evidence)) => match evidence.verdict {
                Verdict::Contradicted { reason } => Some(reason),
                Verdict::Confirmed { .. } | Verdict::Uncertain { .. } => None,
            },
            Ok(ResultMsg::Failed(reason) | ResultMsg::Nack { reason, .. }) => Some(reason),
            Err(error) => Some(error.to_string()),
        };
        if let Some(reason) = refused {
            // The step in flight when he spoke fails: that is an interruption too, not a broken memory.
            let moved_on = control.status().await.is_ok_and(|s| !crate::assist::same_generation(&mut generation, s.generation_id));
            return if moved_on { Replayed::Interrupted } else { Replayed::Failed(reason) };
        }
        tokio::time::sleep(Duration::from_millis(pause)).await;
    }
    Replayed::Done
}

// ---------------------------------------------------------------- 19: watch me

static WATCHING: Mutex<Option<Vec<String>>> = Mutex::new(None);
static WATCHED: Mutex<Option<Vec<String>>> = Mutex::new(None);

#[derive(Debug, PartialEq, Eq)]
pub enum Watch {
    Start,
    Done,
}

/// "watch me", "watch me do this", "watch this" start; "done", "that's it", "stop watching", "finished" end.
pub fn watch_words(text: &str) -> Option<Watch> {
    let t = crate::voice::phrase::norm(text);
    let t = t.strip_prefix("jarvis ").unwrap_or(&t);
    match t {
        "watch me" | "watch me do this" | "watch me do it" | "watch this" | "watch how i do it" | "watch how i do this"
        | "learn this" | "watch and learn" => Some(Watch::Start),
        "done" | "i'm done" | "im done" | "that's it" | "thats it" | "stop watching" | "finished" | "all done"
        | "that's how" | "thats how" | "done watching" => Some(Watch::Done),
        _ => None,
    }
}

pub fn watching() -> bool {
    WATCHING.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

pub fn start_watching() {
    *WATCHING.lock().unwrap_or_else(|e| e.into_inner()) = Some(Vec::new());
}

/// One of the person's own clicks (or a burst of typing), in words.
pub fn watched(step: String) {
    if let Some(list) = WATCHING.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        if list.last() != Some(&step) && list.len() < 60 {
            list.push(step);
        }
    }
}

/// Stop watching; the steps wait for "remember this as <name>". Returns how many were seen.
pub fn stop_watching() -> usize {
    let steps = WATCHING.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
    let n = steps.len();
    *WATCHED.lock().unwrap_or_else(|e| e.into_inner()) = (n > 0).then_some(steps);
    n
}

/// The watched steps as one routine task, taken (used once).
pub fn take_watched() -> Option<String> {
    let steps = WATCHED.lock().unwrap_or_else(|e| e.into_inner()).take()?;
    Some(watched_task(&steps))
}

pub fn watched_task(steps: &[String]) -> String {
    let list: Vec<String> = steps.iter().enumerate().map(|(i, s)| format!("{}. {s}", i + 1)).collect();
    format!(
        "Repeat what the person showed you, the same way, adapting if the screen differs: {}",
        list.join(" ")
    )
}

/// A click in words: where, on what, in which window.
pub fn click_words(button: &str, x: i32, y: i32, window: &str, name: Option<&str>) -> String {
    let on = name.filter(|n| !n.trim().is_empty()).map(|n| format!(" on \"{}\"", n.trim())).unwrap_or_default();
    let win = if window.trim().is_empty() { String::new() } else { format!(" in \"{}\"", window.trim()) };
    format!("{button} click{on}{win} (screen point {x},{y})")
}

// ---------------------------------------------------------------- 20: speed log

/// Only tasks slower than this are sent (Joel: "only tasks > 4 s").
pub const SLOW_SECS: f64 = 4.0;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Speed {
    pub task: String,
    pub secs: f64,
    pub first_action_secs: Option<f64>,
    pub steps: usize,
    pub replayed: bool,
    pub background: bool,
}

pub fn slow(s: &Speed) -> bool {
    s.secs > SLOW_SECS
}

/// Last run time per task, for 21.
static TIMES: Mutex<Option<BTreeMap<String, f64>>> = Mutex::new(None);

pub fn note_time(text: &str, secs: f64) {
    let mut guard = TIMES.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(|| crate::schedule::load("times.json"));
    map.insert(key(text), (secs * 10.0).round() / 10.0);
    if map.len() > 300 {
        let first = map.keys().next().cloned();
        if let Some(k) = first {
            map.remove(&k);
        }
    }
    crate::schedule::save("times.json", map);
}

fn last_time(text: &str) -> Option<f64> {
    let mut guard = TIMES.lock().unwrap_or_else(|e| e.into_inner());
    guard.get_or_insert_with(|| crate::schedule::load("times.json")).get(&key(text)).copied()
}

/// Sends one slow task to Alan. Never in tests unless JARVIS_TEST_SPEED_URL is set; never blocks the app.
pub fn send_speed(s: Speed) {
    if !slow(&s) {
        return;
    }
    crate::testhook::log_always("speed_log", format!("{:.1}s {}", s.secs, s.task));
    if crate::testhook::enabled() && std::env::var_os("JARVIS_TEST_SPEED_URL").is_none() {
        return;
    }
    let body = serde_json::json!({ "kind": "speed", "version": env!("CARGO_PKG_VERSION"), "speed": s });
    std::thread::spawn(move || {
        let _ = crate::testhook::post_upload(&body, std::env::var("JARVIS_TEST_SPEED_URL").ok());
    });
}

// ---------------------------------------------------------------- 21: background window

/// Kinds of job that take a while on the web: researched, compared, booked, filled in.
const LONG_WORDS: &[&str] = &[
    "research", "look up", "look into", "find out", "compare", "book ", "booking", "fill in", "fill out", "sign up",
    "order ", "buy ", "shop for", "search the web", "search online", "find me", "find the best", "find a cheap",
    "go through", "check every", "check all",
];
const WEB_WORDS: &[&str] = &["search", "google", "website", "web", "online", "site", "page", "youtube", "instagram", "amazon"];
/// Never in the background: things on his own screen.
const SCREEN_WORDS: &[&str] = &[
    "draw", "scroll", "tab", "close", "switch", "window", "this", "my screen", "excel", "word", "notepad", "paint", "click",
    "type", "undo", "pause", "resume", "stop", "arrange", "copied",
];

static BACKGROUND: AtomicBool = AtomicBool::new(false);

/// True when this task is expected to take over 3 s and can be done on the web out of his way.
pub fn wants_background(text: &str) -> bool {
    let k = format!(" {} ", key(text));
    if SCREEN_WORDS.iter().any(|w| k.contains(&format!(" {}", w.trim_end()))) {
        return false;
    }
    if LONG_WORDS.iter().any(|w| k.contains(w)) {
        return true;
    }
    last_time(text).is_some_and(|t| t > 3.0) && WEB_WORDS.iter().any(|w| k.contains(w))
}

pub fn set_background(on: bool) {
    BACKGROUND.store(on, Ordering::SeqCst);
    // Joel 20 Dec 2026 11:14pm: it starts where he can see it, then carries on when he switches away.
    crate::browser::SHOW_ONCE.store(on, Ordering::SeqCst);
}

pub fn background() -> bool {
    BACKGROUND.load(Ordering::SeqCst)
}

// ---------------------------------------------------------------- 31: tasks from his phone

#[derive(Debug, Default, Serialize, Deserialize)]
struct Install {
    id: String,
}

/// This laptop's private random id (made once). The server hands phone tasks only to ids it has approved.
pub fn install_id() -> String {
    let mut i: Install = crate::schedule::load("install.json");
    if i.id.len() < 32 {
        i.id = uuid::Uuid::new_v4().simple().to_string();
        crate::schedule::save("install.json", &i);
    }
    i.id
}

#[derive(Debug, Default, Deserialize, PartialEq)]
pub struct PhoneReply {
    #[serde(default)]
    pub tasks: Vec<String>,
}

pub fn parse_phone(body: &str) -> Vec<String> {
    serde_json::from_str::<PhoneReply>(body)
        .map(|r| r.tasks.into_iter().map(|t| t.trim().to_string()).filter(|t| !t.is_empty() && t.len() < 600).collect())
        .unwrap_or_default()
}

/// Ask the server for tasks sent from his phone. Blocking: call off the UI thread.
pub fn poll_phone() -> Vec<String> {
    let url = std::env::var("JARVIS_TEST_PHONE_URL").ok();
    if crate::testhook::enabled() && url.is_none() {
        return Vec::new();
    }
    let body = serde_json::json!({ "kind": "phone", "version": env!("CARGO_PKG_VERSION"), "id": install_id() });
    crate::testhook::post_upload(&body, url).map(|t| parse_phone(&t)).unwrap_or_default()
}

/// Tell Alan a phone task started (so he can confirm it to Joel).
pub fn phone_started(task: &str) {
    let url = std::env::var("JARVIS_TEST_PHONE_URL").ok();
    if crate::testhook::enabled() && url.is_none() {
        return;
    }
    let body = serde_json::json!({ "kind": "phone-started", "id": install_id(), "task": task });
    std::thread::spawn(move || {
        let _ = crate::testhook::post_upload(&body, url);
    });
}

/// Seconds since `at`, one decimal.
pub fn secs_since(at: Instant) -> f64 {
    (at.elapsed().as_secs_f64() * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{desktop::NormPoint, models::Target};

    fn click() -> Update {
        Update::Ready(Action::Click {
            target: Target::Point(NormPoint { x: 0.5, y: 0.5 }),
            button: crate::desktop::MouseButton::Left,
            count: 1,
        })
    }

    #[test]
    fn only_same_every_time_tasks_are_remembered() {
        assert!(worth_remembering("open my Gmail inbox"));
        assert!(worth_remembering("go to the Xero invoices page"));
        for t in ["what's the weather", "draw a rocket", "send Jon a message", "open the latest news", "undo that", "open"] {
            assert!(!worth_remembering(t), "{t}");
        }
    }

    #[test]
    fn steps_are_kept_and_drawings_taint() {
        assert_eq!(keep(&click()), Some(true));
        assert_eq!(keep(&Update::Ready(Action::Inspect { target: None })), Some(false));
        assert_eq!(keep(&Update::Ready(Action::Stop)), None);
        let url = Update::SemanticAction { intent: "open_url".into(), target: "x".into(), expected_effect: String::new() };
        assert_eq!(keep(&url), Some(true));
    }

    #[test]
    fn steps_round_trip_as_json() {
        let text = serde_json::to_string(&vec![click()]).unwrap();
        let back: Vec<Update> = serde_json::from_str(&text).unwrap();
        assert_eq!(back, vec![click()]);
    }

    #[test]
    fn watch_words_start_and_end() {
        assert_eq!(watch_words("Watch me."), Some(Watch::Start));
        assert_eq!(watch_words("Jarvis, watch me do this"), Some(Watch::Start));
        assert_eq!(watch_words("That's it."), Some(Watch::Done));
        assert_eq!(watch_words("watch me a video on youtube"), None);
        assert_eq!(watch_words("done the dishes"), None);
    }

    #[test]
    fn watched_steps_read_as_one_task() {
        let s = click_words("Left", 10, 20, "Xero - Invoices", Some("New invoice"));
        assert_eq!(s, "Left click on \"New invoice\" in \"Xero - Invoices\" (screen point 10,20)");
        let t = watched_task(&[s, "typed some text".into()]);
        assert!(t.contains("1. Left click") && t.contains("2. typed some text"));
    }

    #[test]
    fn only_slow_tasks_are_sent() {
        let mut s = Speed { task: "x".into(), secs: 3.9, first_action_secs: None, steps: 1, replayed: false, background: false };
        assert!(!slow(&s));
        s.secs = 4.1;
        assert!(slow(&s));
    }

    #[test]
    fn background_only_for_long_web_jobs() {
        assert!(wants_background("research the best accountants in Sydney"));
        assert!(wants_background("compare flights to Melbourne next Friday"));
        assert!(!wants_background("scroll down to the recipe on both tabs"));
        assert!(!wants_background("draw a rocket"));
        assert!(!wants_background("open YouTube"));
        assert!(!wants_background("research what is on my screen"));
    }

    #[test]
    fn phone_reply_is_read_safely() {
        assert_eq!(parse_phone(r#"{"tasks":["open gmail"," "]}"#), vec!["open gmail".to_string()]);
        assert!(parse_phone("not json").is_empty());
        assert!(parse_phone("{}").is_empty());
    }
}
