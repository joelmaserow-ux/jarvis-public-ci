//! 1.6.44 ideas 34 to 38 (Joel 21 Dec 2026): the spoken helpers that run on the laptop first and only then hand a task to
//! Claude: draft a reply (reply.rs), "what's next today" (below), copy the text on screen (below), pick up where I left off
//! (resume.rs) and learn from a correction (correct.rs). One router, `State::route`, is called by voice_app for each
//! sentence; it says words itself, or turns the sentence into a Claude task, or does nothing.
//! Pure and tested here; voice_app does the speaking and the clipboard.
//! OWNER: assist.rs TEST: cargo test --lib assist_

use std::sync::LazyLock;

use regex::Regex;

use crate::{
    control::{ControlError, SessionState},
    correct, reply, resume,
};

// ---------------------------------------------------------------- 35: what's next today

/// 1.6.44 idea 35 (Joel 21 Dec 2026): "what's next today" reads out the next two calendar items. ONLY on that request: nothing
/// in Jarvis ever speaks the calendar by itself (no morning briefing, not on wake, not on a timer).
/// OWNER: assist.rs TEST: cargo test --lib assist_agenda_
static NEXT_ASK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:jarvis|please|hey|ok|okay|and)\s+)*(?:(?:can|could) you (?:tell me|read(?: out)?|check)\s+)?(?:(?:what'?s|what is|whats)(?:\s+my)?\s+(?:next|up next|coming up(?: next)?|on next|happening next)(?:\s+(?:meeting|appointment|event|thing|item|one))?|(?:what do i have|what have i got|do i have anything|what'?s on)\s+(?:next|coming up|on next)|(?:what'?s|what is)\s+(?:on\s+)?my\s+(?:next|upcoming)\s+(?:meeting|appointment|event|calendar item)|(?:my\s+)?next\s+(?:meeting|appointment|event|calendar item))(?:\s+(?:today|on my calendar|in my calendar|on the calendar|in the calendar|on my schedule|on my agenda|for today|this morning|this afternoon|tonight|now|on today|in my day|please|jarvis))*$").unwrap()
});

pub fn is_whats_next(text: &str) -> bool {
    NEXT_ASK.is_match(&crate::voice::phrase::norm(text))
}

/// The task for Claude: two short spoken lines from the calendar the person has open or connected. It reads only.
pub fn agenda_task() -> String {
    "Read the person's calendar and tell them the next two items still to come today (or the next two if none are left today). \
Use the calendar they have open or connected: look at an open Google Calendar or Outlook window first, then a calendar connector. \
Reply in at most two short spoken lines, each one item with its time, for example: 10:30am, standup with Jon. Then 1pm, dentist. \
No preamble, no dashes, no emoji. If you cannot reach a calendar, say that in one short line. Only read: never accept, change, delete or send anything."
        .to_string()
}

// ---------------------------------------------------------------- 36: copy the text on screen

/// 1.6.44 idea 36 (Joel 21 Dec 2026): "copy that text", "copy the text on screen", "copy what it says": the text is read off the
/// screen (the repo's UI Automation feed lists items, not their text, so the screenshot read by Claude's vision is the way),
/// put on the clipboard by Jarvis itself, and Jarvis says "Copied." and the first few words.
/// OWNER: assist.rs TEST: cargo test --lib assist_copy_
static COPY_ASK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:jarvis|please|hey|ok|okay|and|can you|could you)\s+)*copy\s+(?:(?:all\s+)?(?:of\s+)?(?:that|this|the|that whole|this whole)\s+(?:selected\s+|highlighted\s+)?(?:text|words|writing|wording|paragraph|message|email|page text)(?:\s+(?:on|from|off|in)\s+(?:the\s+|this\s+|my\s+)?(?:screen|page|window|here|this))?|(?:the\s+)?(?:selected|highlighted)\s+text|(?:what|everything)\s+(?:it|that|this|the screen|the page)\s+says|what(?:'s| is)\s+(?:on|written on)\s+(?:the\s+|my\s+)?(?:screen|page)|(?:all\s+)?(?:the\s+)?text\s+(?:on|from|off)\s+(?:the\s+|this\s+|my\s+)?(?:screen|page|window))(?:\s+(?:to|onto|into)\s+(?:the\s+|my\s+)?clipboard)?(?:\s+(?:please|jarvis))*$").unwrap()
});

pub fn is_copy_text(text: &str) -> bool {
    COPY_ASK.is_match(&crate::voice::phrase::norm(text))
}

/// Longest text put on the clipboard.
const MAX_COPY: usize = 4000;

pub fn copy_task() -> String {
    "Read the text the person means, off the screen in front of them. If some text is selected or highlighted, use exactly that text; \
otherwise use the main body text of the front window. Copy it character for character, no summary and no fixes, at most 3000 characters. \
Reply only like this: TEXT: <<<the text>>>. Do not copy, click or type anything yourself: Jarvis does the copying. \
If you cannot read any text, say so in one short line and write no TEXT."
        .to_string()
}

/// The text inside "TEXT: <<<...>>>".
pub fn extract_text(reply: &str) -> Option<String> {
    let start = reply.find("<<<")? + 3;
    let end = reply.rfind(">>>").filter(|e| *e >= start)?;
    let text: String = reply[start..end].trim().chars().take(MAX_COPY).collect();
    (!text.trim().is_empty()).then_some(text)
}

/// 1.6.44 (K25: the heading was selected but Claude's screen read copied the whole page): the clipboard is set to this marker, Ctrl+C is
/// sent to the front window, and whatever is on the clipboard afterwards that is not the marker is the selection.
pub const SELECTION_MARK: &str = "\u{200B}jarvis-selection-probe\u{200B}";

pub fn selection_result(after: Option<&str>) -> Option<String> {
    let t = after?;
    (t != SELECTION_MARK && !t.contains("jarvis-selection-probe") && !t.trim().is_empty()).then(|| t.chars().take(MAX_COPY).collect())
}

/// "Copied." and the first few words, short enough to say.
pub fn copied_line(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let first = words.iter().take(6).copied().collect::<Vec<_>>().join(" ");
    let first = first.trim_matches(|c: char| !c.is_alphanumeric() && c != '"' && c != '\'' && c != '(').to_string();
    if first.is_empty() {
        "Copied.".to_string()
    } else if words.len() > 6 {
        format!("Copied. It starts: {first}")
    } else {
        format!("Copied. {first}")
    }
}

// ---------------------------------------------------------------- why something failed

/// The pill's words for a failed task: plain English, never raw error text. None: the person stopped it, so it is not
/// a failure. The brain's own notices (plan limit, busy servers) are already plain and pass through.
pub fn plain_reason(reason: &str) -> Option<String> {
    let text = reason.strip_prefix("Model unavailable: ").unwrap_or(reason);
    let lower = text.to_lowercase();
    if lower == "model request cancelled" || lower == "desktop operation cancelled" {
        return None;
    }
    if ["claude's ", "claude is ", "your claude plan", "claude code is not installed"].iter().any(|p| lower.starts_with(p)) {
        return Some(text.to_string());
    }
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    let said = if has(&["/login", "not signed in", "authentication"]) {
        "Claude stopped. Say it again. If it keeps happening, open a terminal, run claude and type /login."
    } else if has(&["overloaded", "529"]) {
        "Claude's servers are busy right now. Say it again in a minute."
    } else if has(&["deadline exceeded", "timed out"]) {
        "That took too long, so I stopped. Say it again."
    } else if has(&["audio ", "microphone"]) {
        "There is a problem with the microphone or speaker. Check it is plugged in and switched on."
    } else if lower.starts_with("desktop ") || lower.starts_with("invalid input") || lower.starts_with("observation ") {
        "I couldn't do that on the screen. Say it again."
    } else if lower.starts_with("model ") || lower.starts_with("invalid ") || has(&["claude code", "error", "{"]) {
        "Something went wrong talking to Claude. Say it again. If it keeps happening, restart Jarvis."
    } else {
        // Jarvis's own sentences ("Confirmation expired. The action was cancelled.").
        text
    };
    Some(said.to_string())
}

/// A new request the session refused only because it was paused, or stopped half a second ago (said in the same breath
/// as "stop"): resume and send it, never drop the words.
pub fn resume_and_resend(refused: &ControlError) -> bool {
    matches!(refused, ControlError::Blocked(SessionState::Paused | SessionState::Terminated))
}

/// Add the next piece of Claude's reply. Whole sentences get a space between them (1.3.0 showed "...page.Waiting for..."), and a sentence that
/// only repeats the one before is dropped: when he keeps talking, Claude answers again ("What shall I draw, sir? What shall I draw, sir?").
pub fn join_reply(reply: &mut String, delta: &str) {
    let ended = reply.ends_with(['.', '!', '?', '…']);
    if ended && delta.trim().split_whitespace().count() >= 2 && reply.trim_end().ends_with(delta.trim()) {
        return;
    }
    if ended && delta.starts_with(|c: char| c.is_alphanumeric()) {
        reply.push(' ');
    }
    reply.push_str(delta);
}

/// Is a running replay still the session's current work? The first call remembers the generation it began in.
pub fn same_generation(first: &mut Option<u64>, now: u64) -> bool {
    *first.get_or_insert(now) == now
}

// ---------------------------------------------------------------- the router

/// Everything the app should do with a sentence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// Say and show these words; nothing else.
    Say(String),
    /// Run this task for Claude instead of the words said.
    Task(String),
    /// Say these words now, and run this task.
    SayTask(String, String),
    /// "copy that text": the app first copies what is SELECTED (Ctrl+C, see `selection_result`); only when nothing was
    /// selected it runs this task, which reads the screen.
    CopyText(String),
    /// The person said "send" with a draft waiting: run this task, which sends it (the app logs `send_step`).
    Send(String),
}

/// What a running task is for, so its reply is used the right way when it ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Capture {
    CopyText,
}

/// What the app does when a captured task ends.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Finish {
    /// Show and say this.
    pub words: String,
    /// Put this on the clipboard.
    pub clipboard: Option<String>,
    /// A testhook event name and detail to log.
    pub event: Option<(&'static str, String)>,
}

#[derive(Debug, Default)]
pub struct State {
    reply: reply::Reply,
    capture: Option<Capture>,
}

/// Any of the sentences this module handles (whole sentence): the controller never starts these early from half of
/// them, because "what's next" is a start of "what's next today" and "reply to this" of "reply to this saying ...".
pub fn is_local_ask(text: &str) -> bool {
    let stripped = crate::voice::phrase::strip_name(text);
    let text = stripped.as_str();
    crate::schedule::is_manage_ask(text)
        || reply::is_draft_ask(text)
        || reply::is_send_word(text)
        || reply::is_drop_word(text)
        || is_whats_next(text)
        || is_copy_text(text)
        || resume::is_resume_ask(text)
        || correct::read(text).is_some()
        || starts_local_ask(text)
}

/// The first words of an ask that may still be coming ("what's next", "copy that", "pick up where"): never an early start.
fn starts_local_ask(text: &str) -> bool {
    let t = crate::voice::phrase::norm(text);
    let t = t.trim_start_matches("jarvis ").trim_start_matches("please ");
    ["what's next", "whats next", "what is next", "copy that", "copy the text", "copy this", "copy what", "reply to this", "reply to that", "draft a reply",
     "pick up where", "where was i", "what was i", "no i meant", "i meant", "that's wrong", "not that one", "snooze", "cancel the reminder", "cancel my reminder"]
        .iter()
        .any(|p| t == *p || t.starts_with(&format!("{p} ")))
}

impl State {
    /// A draft task or a capture is waiting for its reply.
    pub fn pending(&self) -> bool {
        self.reply.drafting() || self.capture.is_some()
    }

    pub fn draft_waiting(&self) -> bool {
        self.reply.waiting()
    }

    /// Read one sentence. `spoken`: from the microphone. `final_reading`: a finished sentence, not an early reading.
    /// `last_task`: the task before this one (for corrections). `now`: unix seconds.
    pub fn route(&mut self, text: &str, spoken: bool, final_reading: bool, last_task: Option<&str>, saved: &resume::Saved, now: u64) -> Option<Route> {
        let stripped = crate::voice::phrase::strip_name(text);
        let text = stripped.as_str();
        match self.reply.step(text, spoken, final_reading, now) {
            reply::Step::Draft(task) => {
                self.capture = None;
                return Some(Route::Task(task));
            }
            reply::Step::Send(task) => return Some(Route::Send(task)),
            reply::Step::Dropped(words) | reply::Step::NothingToSend(words) => return Some(Route::Say(words)),
            reply::Step::None => {}
        }
        // Ask-like sentences only act on a finished sentence: half of one ("what's next") may be the start of another.
        if !final_reading {
            return None;
        }
        if is_whats_next(text) {
            self.reply.drop_draft();
            return Some(Route::Task(agenda_task()));
        }
        if is_copy_text(text) {
            self.reply.drop_draft();
            self.capture = Some(Capture::CopyText);
            return Some(Route::CopyText(copy_task()));
        }
        if resume::is_resume_ask(text) {
            self.reply.drop_draft();
            // Nothing in resume.json (or no file): the last task in the history is still the last task.
            let from_history;
            let saved = if saved.task.trim().is_empty() && last_task.is_some() {
                from_history = resume::Saved { task: last_task.unwrap_or_default().to_string(), at: now, windows: Vec::new() };
                &from_history
            } else {
                saved
            };
            return Some(match resume::resume_task(saved, now) {
                Some(task) => Route::Task(task),
                None => Route::Say("I don't have an earlier task to pick up yet.".to_string()),
            });
        }
        if let Some(mut c) = correct::read(text) {
            if c.wrong.is_none() && !c.choice {
                c.wrong = last_task.and_then(|t| correct::guess_wrong(t, &c.right));
            }
            self.reply.drop_draft();
            return Some(Route::SayTask(correct::got_it(&c), correct::redo_task(&c, last_task)));
        }
        None
    }

    /// Another task started, or one was stopped: nothing is waiting for its reply or for "send" any more.
    pub fn cancel_pending(&mut self) {
        self.capture = None;
        self.reply.cancel();
    }

    /// A quick local action changed what is in front: the waiting draft no longer belongs to it.
    pub fn drop_draft(&mut self) {
        self.reply.drop_draft();
    }

    /// The correction's lesson, for the app to save (kept separate so the router stays pure).
    pub fn lesson_for(&self, text: &str, last_task: Option<&str>) -> Option<String> {
        let stripped = crate::voice::phrase::strip_name(text);
        let text = stripped.as_str();
        let mut c = correct::read(text)?;
        if c.wrong.is_none() && !c.choice {
            c.wrong = last_task.and_then(|t| correct::guess_wrong(t, &c.right));
        }
        Some(correct::lesson(&c, last_task))
    }

    /// A task that was started from this module ended with `reply`. None when it was not one of ours.
    pub fn task_finished(&mut self, reply_text: &str, now: u64) -> Option<Finish> {
        if self.reply.drafting() {
            return match self.reply.finished(reply_text, now) {
                Some(words) => {
                    let draft = self.reply.draft().unwrap_or_default().to_string();
                    Some(Finish { words, clipboard: None, event: Some(("draft", draft)) })
                }
                None => {
                    let plain = crate::reply::tidy(reply_text);
                    let words = if plain.is_empty() { "I couldn't see a message to reply to.".to_string() } else { plain };
                    Some(Finish { words, clipboard: None, event: Some(("draft", "none".to_string())) })
                }
            };
        }
        match self.capture.take()? {
            Capture::CopyText => Some(match extract_text(reply_text) {
                Some(text) => Finish { words: copied_line(&text), event: Some(("copy_text", format!("{} chars", text.chars().count()))), clipboard: Some(text) },
                None => Finish { words: "I couldn't read any text to copy.".to_string(), clipboard: None, event: Some(("copy_text", "none".to_string())) },
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 5_000_000;

    fn route(s: &mut State, t: &str) -> Option<Route> {
        s.route(t, true, true, Some("Show the weather in Manly"), &resume::Saved::default(), NOW)
    }

    #[test]
    fn assist_agenda_whats_next_variants() {
        for t in ["What's next today?", "what's next", "What is next today", "Jarvis, what's next on my calendar", "what's my next meeting", "what's up next",
                  "what do I have next", "what's coming up next today", "next meeting", "what's next on my schedule", "whats next today please", "what's my next appointment"] {
            assert!(is_whats_next(t), "{t}");
        }
        for t in ["what's the weather", "what's next in this tutorial video", "next tab", "open my calendar", "what time is it", "show me the calendar", "what's on TV", "good morning"] {
            assert!(!is_whats_next(t), "{t}");
        }
        let t = agenda_task();
        assert!(t.contains("two") && t.contains("Google Calendar") && t.contains("Outlook") && t.contains("Only read"), "{t}");
        assert!(!t.contains('\u{2014}') && !t.contains('\u{2013}'));
    }

    /// Never an automatic or morning briefing: the calendar task is built only from the person's words, and the app never
    /// names it anywhere else.
    #[test]
    fn assist_agenda_never_unprompted() {
        let mut s = State::default();
        for t in ["", "Jarvis", "hey Jarvis", "good morning", "good morning Jarvis", "morning", "open my calendar", "what's the date", "wake up", "hello",
                  "what's on", "tell me about my day", "how's my day looking", "show my calendar", "[The person kept talking: x]"] {
            let r = route(&mut s, t);
            assert!(!matches!(&r, Some(Route::Task(x)) if x == &agenda_task()), "{t}");
        }
        assert!(matches!(route(&mut s, "what's next today"), Some(Route::Task(x)) if x == agenda_task()));
        // The app source only reaches the calendar through the router; no timer, wake or start-up path names it.
        let app = include_str!("voice_app.rs");
        assert!(!app.contains("agenda_task") && !app.contains("is_whats_next"), "voice_app must not build the calendar task itself");
        let schedule = include_str!("schedule.rs");
        assert!(!schedule.contains("agenda_task"));
        assert!(app.contains("assist.route("), "the router is the one way in");
    }

    #[test]
    fn assist_copy_phrases_and_reply_use() {
        for t in ["copy that text", "Copy the text on screen", "copy the text on the screen", "copy what it says", "copy this text", "Copy the selected text",
                  "copy all the text on this page", "copy what it says to the clipboard", "copy the text from the screen", "copy what's on the screen", "Jarvis, copy that text please"] {
            assert!(is_copy_text(t), "{t}");
        }
        for t in ["copy that", "copy", "copy the file to the desktop", "copy this to Jon", "paste the text", "copy it"] {
            assert!(!is_copy_text(t), "{t}");
        }
        assert_eq!(extract_text("TEXT: <<<Chocolate cake recipe\nMix well>>>").unwrap(), "Chocolate cake recipe\nMix well");
        assert!(extract_text("I can't read any text").is_none());
        assert!(extract_text("TEXT: <<<   >>>").is_none());
        assert_eq!(copied_line("Chocolate cake recipe: mix the flour and sugar well"), "Copied. It starts: Chocolate cake recipe: mix the flour");
        assert_eq!(copied_line("Hello Jon"), "Copied. Hello Jon");
        assert_eq!(copied_line("   "), "Copied.");
        assert!(copy_task().contains("Do not copy"));
    }

    #[test]
    fn assist_copy_selection_comes_first() {
        // Ctrl+C left the marker: nothing was selected, so the screen read runs. Anything else is the selection.
        assert_eq!(selection_result(Some(SELECTION_MARK)), None);
        assert_eq!(selection_result(None), None);
        assert_eq!(selection_result(Some("  ")), None);
        assert_eq!(selection_result(Some("Recipe: Chocolate chip cookies")).as_deref(), Some("Recipe: Chocolate chip cookies"));
        // Said with the name mis-heard in front, it is still the copy ask.
        assert!(matches!(route(&mut State::default(), "Javas, copy that text."), Some(Route::CopyText(_))));
    }

    #[test]
    fn assist_copy_task_finishes_with_the_clipboard_and_a_short_line() {
        let mut s = State::default();
        assert!(matches!(route(&mut s, "copy that text"), Some(Route::CopyText(_))));
        assert!(s.pending());
        let f = s.task_finished("TEXT: <<<Recipe: chocolate cake>>>", NOW).unwrap();
        assert_eq!(f.clipboard.as_deref(), Some("Recipe: chocolate cake"));
        assert!(f.words.starts_with("Copied."));
        assert!(!s.pending());
        assert!(s.task_finished("anything", NOW).is_none(), "not ours any more");
        // No text: nothing on the clipboard, honest line.
        route(&mut s, "Javas, copy the text on screen");
        let f = s.task_finished("I can't see any text.", NOW).unwrap();
        assert!(f.clipboard.is_none() && f.words.contains("couldn't"));
    }

    #[test]
    fn assist_reply_flow_end_to_end_sends_only_on_spoken_send() {
        let mut s = State::default();
        let Some(Route::Task(draft_task)) = route(&mut s, "reply to this") else { panic!() };
        assert!(draft_task.contains("DO NOT send"));
        let f = s.task_finished("DRAFT: <<<Hi Sam, Friday lunch works. See you then.>>>", NOW).unwrap();
        assert!(f.words.starts_with("Draft: Hi Sam") && f.words.contains("Say send"), "{}", f.words);
        assert!(s.draft_waiting());
        // typed or early "send" does nothing
        assert!(s.route("send", false, true, None, &resume::Saved::default(), NOW + 1).is_none());
        assert!(s.route("send", true, false, None, &resume::Saved::default(), NOW + 1).is_none());
        let Some(Route::Send(send)) = route(&mut s, "send") else { panic!("send") };
        assert!(send.contains("Friday lunch works") && !s.draft_waiting());
    }

    #[test]
    fn assist_draft_is_not_armed_after_another_task() {
        let waiting = || {
            let mut s = State::default();
            route(&mut s, "reply to this");
            s.task_finished("DRAFT: <<<Hi Sam, Friday works.>>>", NOW).unwrap();
            assert!(s.draft_waiting());
            s
        };
        // Another sentence starts a task (the app calls cancel_pending).
        let mut s = waiting();
        s.cancel_pending();
        assert!(!s.draft_waiting());
        assert!(!matches!(route(&mut s, "send it"), Some(Route::Send(_))));
        // A quick local action (the app calls drop_draft).
        let mut s = waiting();
        s.drop_draft();
        assert!(!s.draft_waiting());
        for other in ["what's next today", "copy that text", "pick up where I left off", "No, I meant Bondi"] {
            let mut s = waiting();
            route(&mut s, other);
            assert!(!s.draft_waiting(), "{other}");
        }
    }

    #[test]
    fn assist_words_said_just_after_a_stop_are_not_thrown_away() {
        assert!(resume_and_resend(&ControlError::Blocked(SessionState::Terminated)));
        assert!(resume_and_resend(&ControlError::Blocked(SessionState::Paused)));
        assert!(!resume_and_resend(&ControlError::Blocked(SessionState::Ready)));
    }

    #[test]
    fn assist_a_replay_stops_when_something_else_takes_over_and_ends_the_session_when_done() {
        let mut first = None;
        assert!(same_generation(&mut first, 4) && same_generation(&mut first, 4));
        assert!(!same_generation(&mut first, 5), "new words or a stop: no more old steps");
        let app = include_str!("voice_app.rs");
        let replay = &app[app.find("fn replay(").unwrap()..];
        assert!(replay.contains("control.replay_done()") && include_str!("learn.rs").contains("same_generation(&mut generation"));
    }

    #[test]
    fn assist_a_repeated_question_is_said_once() {
        let mut reply = String::new();
        join_reply(&mut reply, "What shall I draw, sir?");
        join_reply(&mut reply, "What shall I draw, sir?");
        assert_eq!(reply, "What shall I draw, sir?");
        join_reply(&mut reply, "A rocket it is.");
        assert_eq!(reply, "What shall I draw, sir? A rocket it is.");
        let mut pieces = String::from("It is 3");
        join_reply(&mut pieces, "3 degrees");
        assert_eq!(pieces, "It is 33 degrees", "pieces of one sentence are joined as they come");
    }

    #[test]
    fn assist_every_failure_has_a_plain_reason() {
        assert_eq!(plain_reason("Model request cancelled"), None, "a stop is not a failure");
        let n = "Model unavailable: Your Claude plan is out of usage for this week. Claude said: \"x\"";
        assert!(plain_reason(n).unwrap().starts_with("Your Claude plan is out of usage"));
        for raw in ["Model unavailable: Claude Code error: API Error: 529 {\"type\":\"overloaded_error\"}",
                    "Model unavailable: Claude Code exited. thread panicked (Not signed in? Run 'claude' once and type /login.)",
                    "Model transport failed: Claude Code output: broken pipe", "Invalid model response: Unexpected tool result",
                    "Model deadline exceeded", "Desktop operation failed: 0x80070005", "Audio capture failed: device gone"] {
            let said = plain_reason(raw).unwrap();
            assert!(!said.contains('{') && !said.contains("Model ") && !said.contains("0x") && !said.contains("panicked"), "{raw} -> {said}");
        }
        assert_eq!(plain_reason("Confirmation expired. The action was cancelled.").unwrap(), "Confirmation expired. The action was cancelled.");
    }

    #[test]
    fn assist_resume_and_correction_routes() {
        let mut s = State::default();
        let none = resume::Saved::default();
        let r = s.route("pick up where I left off", true, true, None, &none, NOW);
        assert_eq!(r, Some(Route::Say("I don't have an earlier task to pick up yet.".into())));
        // No resume file but a task in the history: that is picked up.
        let Some(Route::Task(t)) = s.route("Jarvis. Pick up where I left off.", true, true, Some("Scroll down to the recipe on both tabs."), &none, NOW) else { panic!() };
        assert!(t.contains("Scroll down to the recipe on both tabs"), "{t}");
        let mut saved = resume::Saved::default();
        saved.note_task("Scroll the recipe tabs", Some("Cake (Chrome)"), NOW - 600);
        let Some(Route::Task(t)) = s.route("where was I", true, true, None, &saved, NOW) else { panic!() };
        assert!(t.contains("Scroll the recipe tabs") && t.contains("10 minutes ago"), "{t}");
        let Some(Route::SayTask(say, task)) = route(&mut s, "No, I meant Bondi") else { panic!() };
        assert_eq!(say, "Got it, Bondi not Manly.");
        assert!(task.contains("Show the weather in Manly") && task.contains("Bondi, not Manly"));
        let lesson = s.lesson_for("No, I meant Bondi", Some("Show the weather in Manly")).unwrap();
        assert!(lesson.contains("Bondi") && lesson.contains("Manly"));
        // Ordinary sentences route nowhere.
        for t in ["open chrome", "what's the weather", "no", "draw a rocket"] {
            assert!(route(&mut s, t).is_none(), "{t}");
        }
    }

    #[test]
    fn assist_local_asks_never_start_early_from_half_a_sentence() {
        for t in ["what's next", "what's next today", "reply to this", "copy that", "copy the text", "pick up where", "No, I meant", "snooze", "where was I"] {
            assert!(is_local_ask(t), "{t}");
        }
        for t in ["open Chrome", "go to Instagram", "scroll down", "what's the weather in Bondi"] {
            assert!(!is_local_ask(t), "{t}");
        }
    }
}
