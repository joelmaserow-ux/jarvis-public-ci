//! The listening session as a pure state machine: inputs in, effects out. The app loop performs the
//! effects (open the mic, draw on the pill, run an instant command, ask Claude).
//!
//! One box for talking or typing (Skydive parity #2): `listening` means the box is open; `typing` says whether
//! it takes words from the keyboard (mic off) or the microphone. Ctrl+D flips `typing`.

use std::time::{Duration, Instant};

use super::{
    VoiceEvent,
    early::{Acted, Early, join, stable_start, rest_after, tokens},
    phrase::{Utterance, addressed, classify, norm},
};
use crate::commands::{Context, Fast, FastAction, match_text};
use crate::overlay::VoiceView;

/// Speech that starts this soon after the box opened is always for Jarvis.
pub const GRACE: Duration = Duration::from_secs(3);
pub const IGNORED_NOTE: &str = "Ignored, not meant for me";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    /// Ctrl+Space, or a tap on the pill, or the menu item.
    Toggle,
    /// Ctrl+D while the box is open.
    SwitchMode,
    /// Escape or focus lost in the typing box.
    Close,
    /// 1.6.16: Ctrl+Shift+Space: listen (never turns listening off).
    Summon,
    /// 1.6.16: Escape while listening: exactly what saying "dismiss Jarvis" does.
    Dismiss,
    /// Words typed in the box and sent with Enter.
    Typed(String),
    /// 1.6.19: rerun a past task ("do that again", or tapped in the tray history): acted on as if just said.
    Replay(String),
    Voice(VoiceEvent),
    /// An instant command finished.
    FastDone(Fast),
    /// A strict launch found no such app: hand the sentence to Claude instead.
    FastMissed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// The box opened or closed.
    Listen(bool),
    /// Microphone on or off (off while typing).
    Mic(bool),
    /// The box is in typing mode (true) or voice mode (false).
    Mode(bool),
    /// What the pill should show about listening.
    View(VoiceView),
    /// The heard words, for the pill.
    Heard(String),
    /// A short note on the pill (speech that was ignored).
    Note(String),
    Fast(Fast, String),
    Claude(String),
    /// "stop": halt the running task, keep listening.
    StopTask,
    /// 1.5.1: "pause" holds the running task; "resume" carries it on.
    PauseTask,
    ResumeTask,
    /// 1.6.16: dismissed ("dismiss Jarvis" or Escape): Jarvis goes back to sleep, hidden until the shortcut.
    Dismissed,
    /// 1.6.19: "do that again": rerun the last task (the app keeps it).
    Again,
}

#[derive(Debug, Default)]
pub struct Controller {
    listening: bool,
    typing: bool,
    hearing: bool,
    note: Option<String>,
    ctx: Context,
    opened_at: Option<Instant>,
    hearing_at: Option<Instant>,
    early: Early,
    /// Jarvis 1.4.0 (real-voice CI 18 Dec 2026): the fast reader can finish a reading AFTER the accurate final
    /// of the same sentence; that late reading started the same task a second time. Once a sentence is final,
    /// readings are ignored until the next one starts (`Hearing`).
    closed: bool,
    /// Jarvis 1.5.1 (Suite K11): the next sentence started (`Hearing`) before the accurate final of the one
    /// that already started a task arrived; that final then started the SAME task again. What the unfinished
    /// sentence did is kept here, briefly, so its late final is matched against it.
    unfinished: Option<(Acted, Instant)>,
    /// 1.6.28: a final sentence that only set up the request ("draw the answer to this question."), joined to the next one.
    lead: Option<(String, Instant)>,
    /// 1.6.29 (see `careful_for`): until then every sentence is held whole, never started at a pause.
    careful_until: Option<Instant>,
}

impl Controller {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn listening(&self) -> bool {
        self.listening
    }

    /// 1.6.28: the person is talking right now (a sentence is being heard and has not closed).
    pub fn hearing(&self) -> bool {
        self.hearing
    }

    pub fn typing(&self) -> bool {
        self.typing
    }

    /// FIX-CLASS answer-or-message-follow-up-started-at-a-pause (1.6.29, Joel 21 Dec 2026 5:22pm test: Jarvis asked "What
    /// should I say to Alan?", his answer "I just used Jarvis. It went pretty well ..." was sent at his first breath and
    /// the rest became a second message; "No no edit ..." and "Delete the most ..." each started a task at a pause and sent
    /// more messages). For the next `secs` every sentence is the person answering Jarvis or talking about the message just
    /// sent: nothing starts at a pause, the sentence is held open like a dictated message, and only the whole sentence goes
    /// to Claude. Stop words still stop at once. OWNER: voice/controller.rs TEST: cargo test --lib careful_
    pub fn careful_for(&mut self, secs: u64, now: Instant) {
        let until = now + std::time::Duration::from_secs(secs);
        if self.careful_until.is_none_or(|u| u < until) {
            self.careful_until = Some(until);
        }
    }

    fn careful(&self, now: Instant) -> bool {
        self.careful_until.is_some_and(|u| now < u)
    }

    fn view(&self) -> Effect {
        Effect::View(VoiceView {
            listening: self.listening,
            hearing: self.hearing,
            note: self.note.clone(),
        })
    }

    fn set_listening(&mut self, on: bool, now: Instant, out: &mut Vec<Effect>) {
        self.listening = on;
        self.hearing = false;
        self.early = Early::default();
        if on {
            self.note = None;
            self.opened_at = Some(now);
        }
        out.push(Effect::Listen(on));
        out.push(Effect::Mic(on && !self.typing));
        out.push(Effect::Mode(self.typing));
        out.push(self.view());
    }

    /// Is this speech for Jarvis? Always yes in the first seconds after the box opened, and for the name.
    fn meant_for_me(&self, text: &str, now: Instant) -> bool {
        let started = self.hearing_at.unwrap_or(now);
        if self.opened_at.is_some_and(|opened| started.saturating_duration_since(opened) <= GRACE) {
            return true;
        }
        addressed(text)
    }

    fn ignore(&mut self, out: &mut Vec<Effect>) {
        out.push(Effect::Note(IGNORED_NOTE.into()));
        out.push(self.view());
    }

    /// True when something already acted on this sentence and the new reading should be ignored until the final.
    /// FIX-CLASS instant-fragment-blocks-the-rest (1.5.20, 1.5.19 K12 runs 1 and 3: the 210 ms pause after "Open a new tab"
    /// ran Ctrl+T, then the complete "...and go to Wikipedia.org." read at the next pause was ignored until the final,
    /// 0.9 s later: 2.1 s against 0.56 s when no fragment had acted). A later reading that starts with the words an instant
    /// command already ran, is a finished sentence, and is a clear page reflex, goes on at once; the final then sees
    /// the same words and adds nothing.
    /// OWNER: voice/controller.rs TEST: cargo test --lib instant_fragment_then_reflex
    fn blocked_by_acted(&self, text: &str) -> bool {
        match &self.early.acted {
            Acted::Nothing => false,
            Acted::Instant(done) => {
                let Utterance::Command(command) = classify(text) else { return true };
                let words = tokens(&command);
                let extends = words.len() > done.len() && done.iter().zip(&words).all(|(a, b)| a.key == b.key);
                !(extends
                    && command.trim_end().ends_with(['.', '!', '?'])
                    && !unsure_early_reading(&command)
                    && crate::control::reflex_url(&command).is_some())
            }
            _ => true,
        }
    }

    /// An interim reading of a sentence still being spoken. Acts only when it is clearly actionable.
    fn partial(&mut self, text: &str, now: Instant, out: &mut Vec<Effect>) {
        if !self.listening || self.typing || self.closed || self.blocked_by_acted(text) {
            return;
        }
        match classify(text) {
            Utterance::Stop => {
                self.early.acted = Acted::Stop;
                out.push(Effect::Heard(text.trim().to_string()));
                out.push(Effect::StopTask);
            }
            Utterance::Pause | Utterance::Resume | Utterance::Again => {}
            Utterance::Command(command)
                if super::phrase::is_stop_start(&command)
                    || (super::interim::busy_or_recent() && super::phrase::is_stop_bare(&command)) =>
            {
                // 1.6.5 (K5): "actually, don't do..." stops at once; the final adds any new task said after it.
                self.early.acted = Acted::Stop;
                out.push(Effect::Heard(command.trim().to_string()));
                out.push(Effect::StopTask);
            }
            Utterance::Command(command) => {
                let words = tokens(&command);
                let prev = std::mem::replace(&mut self.early.prev, words.clone());
                let prev_tail = std::mem::replace(&mut self.early.prev_tail, self.early.in_tail);
                // 1.5.1 (Suite K4 r8: "Open Instagram, actually no." launched "instagram actually no" at once):
                // a reading with change-of-mind words or a stutter never acts early, the final decides.
                if unsure_early_reading(&command) {
                    return;
                }
                // 1.6.9: a message being dictated is never started early; the sentence is held open through pauses.
                // 1.6.28: so is a sentence that points at words still to come ("draw the answer to this question").
                // 1.6.29: so is an answer to Jarvis's own question, and anything said just after a message was sent.
                if dictating(&command) || points_ahead(&command) || self.careful(now) {
                    super::vad::hold_long();
                    return;
                }
                if let Some(fast) = match_text(&command, &self.ctx, now) {
                    // 1.5.16: find-on-page waits for the pause (tail), so "scroll to the recipe" never fires before
                    // "on both tabs" is heard.
                    if fast.said.starts_with(crate::commands::FIND_SAID) {
                        // A second live reading that grew from the first and ends a sentence acts now, like a task would.
                        let grew = !prev.is_empty() && prev.len() < words.len() && prev.iter().zip(&words).all(|(a, b)| a.key == b.key);
                        if grew && command.trim_end().ends_with(['.', '!', '?']) {
                            self.early.acted = Acted::Instant(words);
                            out.push(Effect::Heard(command.clone()));
                            out.push(Effect::Fast(fast, command));
                        }
                        return;
                    }
                    // Keys and scrolling are safe to run at once; a launch or typed text waits for two identical readings.
                    let simple = fast.actions.iter().all(|a| matches!(a, FastAction::Key { .. } | FastAction::Scroll { .. }));
                    // FIX-CLASS vad-early-read-vs-sentence-close (1.5.19, K4 without holding interims): a launch is confirmed by two
                    // identical readings, but never when the first was the early pause (Tail) reading, so "Open Instagram" read
                    // at 210 ms and again inside the same mid-sentence pause ("...actually no") does not launch. Interims keep
                    // running, so Claude tasks and stops are not held (1.5.18 K12 median 2.74 s).
                    // OWNER: voice/controller.rs TEST: cargo test --lib early_tail_reading_never_confirms_a_launch
                    if simple || (prev == words && !prev_tail) {
                        self.early.acted = Acted::Instant(words);
                        out.push(Effect::Heard(command.clone()));
                        out.push(Effect::Fast(fast, command));
                    }
                    return;
                }
                // Jarvis 1.3.0 (Joel 18 Dec 2026 10:17pm: "it needs to get things done in under a second"): a
                // reading that is already a complete, clear reflex ("go to Mr Beast on Instagram") acts at once on
                // that reading, without waiting for the pause and the final pass. Opening a page is undoable, and
                // if more words follow the final sentence still goes to Claude in full.
                if crate::control::reflex_url(&command).is_some() {
                    self.early.acted = Acted::Instant(words);
                    out.push(Effect::Heard(command.clone()));
                    out.push(Effect::Claude(command));
                    return;
                }
                if !self.meant_for_me(&command, now) {
                    return;
                }
                // A sentence that starts like a reflex waits until it is complete, so a half-heard
                // "go to Mr Beast on" never starts a Claude task.
                if reflex_opening(&command) {
                    return;
                }
                if let Some(start) = stable_start(&prev, &words) {
                    // FIX-CLASS early-start-on-a-cut-phrase (1.5.1 speed round 50425790678, 19 Dec 2026; FOUNDER-RULE Joel
                    // 19 Dec 2026: "we need to get complex tasks done perfectly and quickly"): when the newest reading goes
                    // past the words two readings agree on, the agreed part ends where an earlier reading was misheard
                    // ("Draw a rocket with a red" from "...a red button." / "...a red body and blue fins."), and Claude acted
                    // on half a sentence. Start from the newest reading only when it is a finished sentence; otherwise wait.
                    // OWNER: voice/controller.rs TEST: cargo test --lib cut_phrase
                    let start = if start.len() < words.len() {
                        let finished = text.trim_end().ends_with(['.', '?', '!']);
                        if !finished || ends_mid_phrase(&words) || unsure_early_reading(&command) {
                            return;
                        }
                        words.clone()
                    } else {
                        start
                    };
                    // FIX-CLASS early-start-on-dangling-word (1.6.26, Joel 21 Dec 2026 "weather in Bondi at 7 am tomorrow" did
                    // nothing; round 50718782337 K20: two readings agreed on "Show the weather in Bondi at", the task started
                    // on that, Claude asked "at what time?" and the rest arrived as "a.m. tomorrow."): agreed words that end
                    // on "at", "in", "the", "and" ... are the person mid-sentence, never a task.
                    // OWNER: voice/controller.rs TEST: cargo test --lib dangling_
                    if ends_mid_phrase(&start) {
                        return;
                    }
                    let said = join(&start);
                    self.early.acted = Acted::Task(start);
                    out.push(Effect::Heard(said.clone()));
                    out.push(Effect::Claude(said));
                }
            }
            Utterance::Nothing | Utterance::Dismiss => {}
        }
    }

    /// Jarvis 1.4.0 (Joel 18 Dec 2026 11:12pm: "the tasks that need Claude are under 1.5 seconds or around
    /// that"): the reading at the first short pause is the whole sentence as the person stopped. Reflexes,
    /// Stop and agreeing readings are handled exactly as any interim; a clear Claude command of three or more
    /// words that does not end mid-phrase starts its task now, instead of after the 540 ms close and the
    /// accurate final pass. If they carry on talking, the final adds only the new words to the running task.
    fn tail(&mut self, text: &str, now: Instant, out: &mut Vec<Effect>) {
        self.early.in_tail = true;
        self.tail_inner(text, now, out);
        self.early.in_tail = false;
    }

    fn tail_inner(&mut self, text: &str, now: Instant, out: &mut Vec<Effect>) {
        if !self.listening || self.typing || self.closed || self.blocked_by_acted(text) {
            return;
        }
        let Utterance::Command(command) = classify(text) else { return self.partial(text, now, out) };
        let words = tokens(&command);
        // 1.5.16 (Joel 19 Dec 2026 10:40pm yes): a complete find-on-page command runs locally at the pause, with
        // no Claude call and no wait for the final reading (K1: 3.8 s, 2.2 s of it in Claude).
        if !ends_mid_phrase(&words)
            && !unsure_early_reading(&command)
            && self.meant_for_me(&command, now)
            && let Some(fast) = match_text(&command, &self.ctx, now)
            && fast.said.starts_with(crate::commands::FIND_SAID)
        {
            self.early.acted = Acted::Instant(words);
            out.push(Effect::Heard(command.clone()));
            out.push(Effect::Fast(fast, command));
            return;
        }
        if dictating(&command) || points_ahead(&command) || self.careful(now) {
            super::vad::hold_long();
            return;
        }
        // FIX-CLASS early-start-on-a-misheard-name (1.6.29, Joel 21 Dec 2026 5:22pm test: the quick reading at his pause was
        // "Check the weather in Banda.", the full reading 0.5 s later "...in Bondi at 7am tomorrow.", and the task had
        // already searched Banda). The quick pause reading hears names (places, people, products) worst, so a sentence that
        // ENDS on a name never starts from that one reading: it waits for a second reading that agrees, or the final.
        // OWNER: voice/controller.rs TEST: cargo test --lib ends_on_a_name_
        if ends_on_a_name(&command) {
            return self.partial(text, now, out);
        }
        if words.len() < TAIL_MIN_WORDS
            || ends_mid_phrase(&words)
            || !self.meant_for_me(&command, now)
            || crate::control::reflex_url(&command).is_some()
            || match_text(&command, &self.ctx, now).is_some()
            || unsure_early_reading(&command)
            || crate::schedule::looks_timed(&command)
        {
            return self.partial(text, now, out);
        }
        self.early.acted = Acted::Task(words);
        out.push(Effect::Heard(command.clone()));
        // Jarvis 1.5.15 (Joel 18 Dec 2026 11:12pm: "the tasks that need Claude are under 1.5 seconds"): a task that
        // starts "scroll down/up ..." scrolls at once while Claude plans the rest (Claude's first words take ~2 s;
        // 1.5.14 K12/K1: 3.77 s to the first action). A scroll is harmless and Claude still finishes the task.
        if let Some(fast) = scroll_lead_in(&command) {
            out.push(Effect::Fast(fast, command.clone()));
        }
        out.push(Effect::Claude(command));
    }

    /// A finished sentence, spoken or typed.
    fn sentence(&mut self, text: &str, spoken: bool, now: Instant, out: &mut Vec<Effect>) {
        self.closed = spoken;
        let mut acted = std::mem::take(&mut self.early.acted);
        self.early = Early::default();
        if let Some((late, at)) = self.unfinished.take()
            && acted == Acted::Nothing
            && now.saturating_duration_since(at) <= std::time::Duration::from_secs(4)
            && matches!(&late, Acted::Task(words) | Acted::Instant(words)
                if words.iter().map(|t| &t.key).eq(tokens(&super::phrase::clean_transcript(text)).iter().map(|t| &t.key)))
        {
            acted = late;
        }
        match classify(text) {
            Utterance::Nothing => out.push(self.view()),
            Utterance::Dismiss => {
                out.push(Effect::Heard("Dismissed".into()));
                self.set_listening(false, now, out);
                out.push(Effect::Dismissed);
            }
            Utterance::Stop => {
                out.push(Effect::Heard(text.trim().to_string()));
                if acted != Acted::Stop {
                    out.push(Effect::StopTask);
                }
                out.push(self.view());
            }
            Utterance::Pause => {
                out.push(Effect::Heard(text.trim().to_string()));
                out.push(Effect::PauseTask);
                out.push(self.view());
            }
            Utterance::Resume => {
                out.push(Effect::Heard(text.trim().to_string()));
                out.push(Effect::ResumeTask);
                out.push(self.view());
            }
            Utterance::Again => {
                out.push(Effect::Heard(text.trim().to_string()));
                if !matches!(acted, Acted::Task(_)) {
                    out.push(Effect::Again);
                }
                out.push(self.view());
            }
            Utterance::Command(command) => {
                let fast = match_text(&command, &self.ctx, now);
                if spoken && fast.is_none() && !matches!(acted, Acted::Task(_)) && !self.meant_for_me(&command, now) {
                    self.ignore(out);
                    return;
                }
                out.push(Effect::Heard(command.clone()));
                match acted {
                    // Jarvis 1.4.0: a task started at the first pause from a misheard fast reading ("Open Claude
                    // Duet. Open Claude") that the accurate final shows is an instant command: stop it, do that.
                    Acted::Task(started) if fast.is_some() && rest_after(&started, &command).is_some() => {
                        out.push(Effect::StopTask);
                        out.push(Effect::Fast(fast.unwrap(), command));
                    }
                    Acted::Task(started) => {
                        // The task already runs: only what came after what it started with joins it.
                        // FOUNDER-RULE Joel 21 Dec 2026: "It should have heard me say at 7 am and ... known this has changed
                        // the task I'm doing now. This is not an extra thing." The rest goes with the WHOLE sentence, marked
                        // as a change to the task already started (round 50718782337 K20 sent only "a.m. tomorrow.").
                        // OWNER: voice/controller.rs TEST: cargo test --lib refine_
                        if let Some(rest) = rest_after(&started, &command) {
                            out.push(Effect::Claude(refine_note(&command, &rest)));
                        }
                    }
                    Acted::Instant(words) if tokens(&command).iter().map(|t| &t.key).eq(words.iter().map(|t| &t.key)) => {}
                    _ => match fast {
                        Some(fast) => out.push(Effect::Fast(fast, command)),
                        None if points_ahead(&command) => {
                            // Set-up only: wait for the question it points at.
                            super::vad::hold_long();
                            self.lead = Some((command, now));
                        }
                        None => {
                            let command = match self.lead.take() {
                                Some((lead, at)) if now.saturating_duration_since(at) <= std::time::Duration::from_secs(12) => {
                                    format!("{} {}", lead.trim(), command.trim())
                                }
                                _ => command,
                            };
                            // 1.6.29: what is said in the next two minutes may edit, add to or delete this message.
                            if dictating(&command) {
                                self.careful_for(120, now);
                            }
                            out.push(Effect::Claude(command))
                        }
                    },
                }
                out.push(self.view());
            }
        }
    }

    pub fn handle(&mut self, input: Input, now: Instant) -> Vec<Effect> {
        let mut out = Vec::new();
        match input {
            Input::Toggle => self.set_listening(!self.listening, now, &mut out),
            Input::Summon => {
                if !self.listening {
                    self.set_listening(true, now, &mut out);
                }
            }
            // FIX-CLASS hide-ignored-when-not-listening (1.6.29, Joel 21 Dec 2026 5:28pm: Escape, the menu's Hide and the
            // shortcut left Jarvis on screen once listening had stopped): Escape, Hide and "dismiss" always take Jarvis
            // off the screen, listening or not. OWNER: voice/controller.rs TEST: cargo test --lib dismiss_always_hides
            Input::Dismiss => {
                if self.listening {
                    out.push(Effect::Heard("Dismissed".into()));
                    self.set_listening(false, now, &mut out);
                }
                out.push(Effect::Dismissed);
            }
            Input::Close => {
                if self.listening {
                    self.set_listening(false, now, &mut out);
                }
            }
            Input::SwitchMode => {
                if self.listening {
                    self.typing = !self.typing;
                    self.hearing = false;
                    self.early = Early::default();
                    out.push(Effect::Mic(!self.typing));
                    out.push(Effect::Mode(self.typing));
                    out.push(self.view());
                }
            }
            Input::Typed(text) => {
                if self.listening && !text.trim().is_empty() {
                    self.sentence(&text, false, now, &mut out);
                    // Sent: the box closes (the mode is kept, so a typist reopens to typing).
                    if self.listening {
                        self.set_listening(false, now, &mut out);
                    }
                }
            }
            Input::Replay(text) => {
                if !text.trim().is_empty() {
                    self.sentence(&text, false, now, &mut out);
                }
            }
            Input::FastDone(fast) => self.ctx.remember(&fast, now),
            Input::FastMissed(text) => out.push(Effect::Claude(text)),
            Input::Voice(event) => match event {
                VoiceEvent::Loading => {
                    self.note = Some("Loading speech model...".into());
                    out.push(self.view());
                }
                VoiceEvent::Ready => {
                    self.note = None;
                    out.push(self.view());
                }
                VoiceEvent::Hearing => {
                    self.hearing = self.listening && !self.typing;
                    self.hearing_at = Some(now);
                    if !self.closed && self.early.acted != Acted::Nothing {
                        self.unfinished = Some((self.early.acted.clone(), now));
                    }
                    self.closed = false;
                    self.early = Early::default();
                    out.push(self.view());
                }
                VoiceEvent::Mic(message) | VoiceEvent::Unavailable(message) => {
                    self.note = Some(message);
                    self.set_listening(false, now, &mut out);
                    // set_listening(false) keeps the note: only turning on clears it.
                }
                VoiceEvent::Partial(text) => self.partial(&text, now, &mut out),
                VoiceEvent::Tail(text) => self.tail(&text, now, &mut out),
                VoiceEvent::Unsure(text) => {
                    self.hearing = false;
                    if !self.listening || self.typing {
                        return out;
                    }
                    // Whisper doubts there was speech: only the name, a Stop, an instant command or the
                    // first seconds after opening make it count.
                    let said_name = norm(&text).split(' ').any(|w| super::phrase::NAME_VARIANTS.contains(&w));
                    let sure = said_name
                        || self.opened_at.is_some_and(|o| self.hearing_at.unwrap_or(now).saturating_duration_since(o) <= GRACE)
                        || matches!(classify(&text), Utterance::Stop)
                        || match_text(&text, &self.ctx, now).is_some();
                    if sure {
                        self.sentence(&text, true, now, &mut out);
                    } else {
                        self.early = Early::default();
                        self.ignore(&mut out);
                    }
                }
                VoiceEvent::Heard(text) => {
                    self.hearing = false;
                    if !self.listening || self.typing {
                        return out;
                    }
                    self.sentence(&text, true, now, &mut out);
                }
            },
        }
        out
    }
}

/// Jarvis 1.5.1 (Suite K4, Joel 19 Dec 2026 "change your mind during a message"): the fast first-pass model
/// heard "Open Instagram, actually no, open YouTube" as "Open Instagram, actually no. Open Instagram, open
/// Instagram, open Instagram..." and the task started from that reading opened Instagram. A first-pause reading
/// that changes its mind, or repeats one phrase three times (the fast model looping), is not trusted: the task
/// waits the moment longer for the accurate final reading.
fn unsure_early_reading(command: &str) -> bool {
    let t = format!(" {} ", norm(command));
    const MIND: &[&str] = &[" actually ", " instead ", " no wait ", " i mean ", " rather ", " scratch that ", " not that ", " change of plan ", " on second thought "];
    if MIND.iter().any(|m| t.contains(m)) {
        return true;
    }
    // The fast model stuttering at the end ("Open a new tab. Open open"): the reading is not finished.
    let words: Vec<String> = norm(command).split(' ').map(str::to_owned).collect();
    if words.len() >= 2 && words[words.len() - 1] == words[words.len() - 2] {
        return true;
    }
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    command
        .split(['.', ',', ';', '!', '?'])
        .map(norm)
        .filter(|c| !c.is_empty())
        .any(|clause| {
            let n = seen.entry(clause).or_insert(0);
            *n += 1;
            *n >= 3
        })
}

/// Jarvis 1.6.9 (Joel 20 Dec 2026: "I told it to send you a specific message and I was kind of rambling ... it sent the
/// first sentence even though I spoke about two paragraphs"): a reading that dictates a message to someone ("message
/// Alan on Discord saying ...", "tell Madi that ...", "send Jon a text ..."). Such a sentence is not started at a
/// pause: the endpointer keeps it open through thinking pauses (vad::LONG_HOLD) and Claude gets the whole message.
/// OWNER: voice/controller.rs TEST: cargo test --lib dictat
fn dictating(command: &str) -> bool {
    let t = format!(" {} ", norm(command));
    // 1.6.27 (broad fixes): every way of sending words to someone, not only message/text/email.
    const VERBS: &[&str] = &[" message ", " text ", " tell ", " email ", " dm ", " reply ", " write to ", " send ", " ask ", " post ",
        " let ", " whatsapp ", " slack ", " tweet ", " comment "];
    const CONTENT: &[&str] = &[" saying ", " say ", " that ", " telling ", " asking ", " about ", " to say ", " message "];
    VERBS.iter().any(|v| t.contains(v)) && (CONTENT.iter().any(|c| t.contains(c)) || t.contains(" tell "))
}

/// 1.6.29: the last word is a name (capitalised, not the first word, not "I"): "weather in Bondi", "message Madi".
fn ends_on_a_name(command: &str) -> bool {
    let words: Vec<&str> = command.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric())).filter(|w| !w.is_empty()).collect();
    let skip = usize::from(words.first().is_some_and(|w| w.eq_ignore_ascii_case("jarvis")));
    words.len() > skip + 1
        && words.last().is_some_and(|w| w.chars().next().is_some_and(char::is_uppercase) && *w != "I" && !w.starts_with("I'"))
}

/// FIX-CLASS acted-before-question-finished (1.6.28, Joel 21 Dec 2026 Bondi test: "Draw on the screen the answer to this
/// question." started a drawing before "is it warm enough tomorrow at 7am to go to the beach in Bondi" was heard, so it drew
/// the wrong place and said "yes" from it). A sentence that points at words still to come is the person setting up the
/// request, on ANY subject: it is never started at a pause and the sentence is held open for the rest.
/// OWNER: voice/controller.rs TEST: cargo test --lib points_ahead_
fn points_ahead(command: &str) -> bool {
    let t = norm(command);
    let padded = format!(" {t} ");
    if command.trim_end().ends_with(':') {
        return true;
    }
    const AHEAD: &[&str] = &[
        " this question", " the following", " my question", " the question is", " here's the question", " here is the question",
        " what i'm about to", " what i am about to", " what i'm going to", " what i am going to", " here's what i want",
        " here is what i want", " listen to this", " this is what i want", " a question for you", " i have a question",
        " i've got a question", " answer this", " work this out", " figure this out",
    ];
    AHEAD.iter().any(|a| padded.contains(a)) && t.split(' ').count() <= 14
}

/// 1.6.26: words heard after a task already started on the first part of the sentence.
pub(crate) fn refine_note(whole: &str, rest: &str) -> String {
    format!("[The person kept talking: their whole sentence was \"{}\". This CHANGES the task already started (not a new or extra job): adjust it to match the whole sentence, keeping what is already done that still fits.] {}", whole.trim(), rest.trim())
}

/// Fewest words for a task started at the first pause.
const TAIL_MIN_WORDS: usize = 3;

/// "Open Spotify and", "message Alan about the": a pause after one of these is the person thinking, not done.
fn ends_mid_phrase(words: &[super::early::Token]) -> bool {
    const DANGLING: [&str; 24] = [
        "and", "then", "to", "the", "a", "an", "of", "on", "in", "at", "for", "with", "about", "from", "my", "his",
        "her", "their", "our", "your", "that", "um", "uh", "so",
    ];
    words.last().is_none_or(|w| DANGLING.contains(&w.key.as_str()))
}

/// The opening words of a reflex command ("go to ...", "open ...", "play ..."): such a sentence is held for
/// the reflex instead of starting a Claude task from half of it.
/// Jarvis 1.5.15: "Scroll down to the recipe on both tabs." starts with a plain scroll the screen can do now.
fn scroll_lead_in(command: &str) -> Option<Fast> {
    let lower = command.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && *w != "jarvis" && *w != "please")
        .collect();
    if words.len() < 3 || words[0] != "scroll" || !matches!(words[1], "down" | "up") {
        return None;
    }
    let up = words[1] == "up";
    Some(Fast {
        actions: vec![FastAction::Scroll { up, amount: 3 }],
        said: format!("scrolled {}", words[1]),
    })
}

fn reflex_opening(text: &str) -> bool {
    let lower = text.to_lowercase();
    let lower = lower.trim_start_matches(|c: char| !c.is_alphanumeric());
    let lower = lower.strip_prefix("jarvis").map(|r| r.trim_start_matches(|c: char| !c.is_alphanumeric())).unwrap_or(lower);
    ["go to ", "open ", "take me to ", "pull up ", "show me ", "bring up ", "visit ", "play ", "watch ", "google ",
     "look up "]
        .iter()
        .any(|p| lower.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claude_tasks(fx: &[Effect]) -> Vec<String> {
        fx.iter().filter_map(|e| if let Effect::Claude(x) = e { Some(x.clone()) } else { None }).collect()
    }

    /// 1.6.29: Joel's 5:22pm log, in order: Jarvis asked "What should I say to Alan?" and the answer went at a breath.
    #[test]
    fn careful_answer_to_a_question_is_held_whole() {
        let mut c = started();
        let t = Instant::now();
        c.careful_for(60, t);
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        let mut all = tail(&mut c, "I just used Jarvis. It went pretty well.", t);
        all.extend(partial(&mut c, "I just used Jarvis. It went pretty well however I think.", t));
        all.extend(partial(&mut c, "I just used Jarvis. It went pretty well however I think.", t));
        assert!(claude_tasks(&all).is_empty(), "nothing at a pause: {all:?}");
        let fx = heard(&mut c, "I just used Jarvis. It went pretty well, however I think the dictation might need some work.");
        assert_eq!(claude_tasks(&fx), vec!["I just used Jarvis. It went pretty well, however I think the dictation might need some work.".to_string()]);
        // Planted: with no question asked, the same pause reading still starts at once (speed kept).
        let mut d = started();
        d.handle(Input::Voice(VoiceEvent::Hearing), t);
        assert!(!claude_tasks(&tail(&mut d, "Draw a big red rocket.", t)).is_empty());
    }

    /// 1.6.29: after a message is sent, "No no edit ...", "Delete the most ..." wait for the whole sentence, any app.
    #[test]
    fn careful_after_a_message_is_sent() {
        for msg in ["Can you please go into Discord and message Alan saying the test went well", "text Madi that we are closed Friday",
                    "send Jon an email saying the report is done"] {
            let mut c = started();
            let t = Instant::now();
            c.handle(Input::Voice(VoiceEvent::Hearing), t);
            heard(&mut c, msg);
            for said in ["No no edit the message.", "Delete the most recent message.", "Add at the end that it misheard Bondi."] {
                c.handle(Input::Voice(VoiceEvent::Hearing), t);
                let fx = tail(&mut c, said, t);
                assert!(claude_tasks(&fx).is_empty(), "{msg} / {said}: {fx:?}");
                assert_eq!(claude_tasks(&heard(&mut c, said)), vec![said.to_string()]);
            }
        }
    }

    /// 1.6.29: a sentence ending on a name never starts from the one quick pause reading ("Banda" for Bondi).
    #[test]
    fn ends_on_a_name_waits_for_an_agreeing_reading() {
        let mut c = started();
        let t = Instant::now();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        let mut all = tail(&mut c, "Check the weather in Banda.", t);
        all.extend(partial(&mut c, "Check the weather in Bondi.", t));
        assert!(claude_tasks(&all).is_empty(), "{all:?}");
        let fx = heard(&mut c, "Check the weather in Bondi at 7am tomorrow.");
        assert_eq!(claude_tasks(&fx), vec!["Check the weather in Bondi at 7am tomorrow.".to_string()]);
        for s in ["Message Madi", "What's the weather in Coogee.", "Play something by Taylor Swift.", "Jarvis, open Spotify"] {
            assert!(ends_on_a_name(s), "{s}");
        }
        for s in ["Draw a rocket.", "Jarvis", "Scroll down", "Can you do it for me, I", "open chrome"] {
            assert!(!ends_on_a_name(s), "{s}");
        }
    }

    /// 1.6.29: Escape, Hide and the shortcut take Jarvis off screen even when listening already stopped.
    #[test]
    fn dismiss_always_hides() {
        let mut c = started();
        let t = Instant::now();
        let fx = c.handle(Input::Dismiss, t);
        assert!(fx.contains(&Effect::Dismissed) && !c.listening(), "listening: {fx:?}");
        let fx = c.handle(Input::Dismiss, t);
        assert!(fx.contains(&Effect::Dismissed), "not listening any more, still hides: {fx:?}");
        let mut d = started();
        d.handle(Input::Toggle, t);
        assert!(!d.listening());
        assert!(d.handle(Input::Dismiss, t).contains(&Effect::Dismissed), "after the pill stopped listening");
    }

    #[test]
    fn dangling_agreed_reading_never_starts_a_task() {
        let mut c = started();
        let t = Instant::now();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        let a = partial(&mut c, "Show the weather in Bondi at", t);
        let b = partial(&mut c, "Show the weather in Bondi at", t);
        assert!(!a.iter().chain(b.iter()).any(|e| matches!(e, Effect::Claude(_))), "{a:?} {b:?}");
        let fx = heard(&mut c, "Show the weather in Bondi at 7 a.m. tomorrow.");
        assert!(fx.contains(&Effect::Claude("Show the weather in Bondi at 7 a.m. tomorrow.".into())), "the whole sentence goes: {fx:?}");
    }

    #[test]
    fn misheard_early_start_is_corrected_by_the_final() {
        // Round 50721297549 K20, the exact readings in order.
        let mut c = started();
        let t = Instant::now();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        let mut all = vec![];
        for p in ["Show the weather.", "Show the weather in Bonnet.", "Show the weather in Bondi.", "Show the weather in Bondi at SIV."] {
            all.extend(partial(&mut c, p, t));
        }
        all.extend(tail(&mut c, "Show the weather in Bondi at 7am tomorrow.", t));
        all.extend(partial(&mut c, "Show the weather in Bondi at 7am tomorrow.", t));
        all.extend(heard(&mut c, "Show the weather in Bondi at 7 a.m. tomorrow."));
        let tasks: Vec<_> = all.iter().filter_map(|e| if let Effect::Claude(x) = e { Some(x.clone()) } else { None }).collect();
        eprintln!("TASKS {tasks:?}");
        assert!(tasks.last().is_some_and(|x| x.contains("7")), "the hour reaches Claude: {tasks:?}");
    }

    #[test]
    fn refine_note_carries_the_whole_sentence() {
        let n = super::refine_note("Show the weather in Bondi at 7 a.m. tomorrow.", "a.m. tomorrow.");
        assert!(n.contains("whole sentence was \"Show the weather in Bondi at 7 a.m. tomorrow.\"") && n.contains("CHANGES the task"));
    }

    #[test]
    fn dictated_messages_are_held_whole() {
        for said in ["Message Alan on Discord saying the drawing was great", "tell Madi that we are closed Friday", "send Jon a message about the clinic", "Open Discord and message Alan saying hi"] {
            assert!(dictating(said), "{said}");
        }
        for said in ["open discord", "draw a rocket", "scroll down", "go to mr beast on instagram", "what's the weather"] {
            assert!(!dictating(said), "{said}");
        }
    }

    fn heard(c: &mut Controller, text: &str) -> Vec<Effect> {
        c.handle(Input::Voice(VoiceEvent::Heard(text.into())), Instant::now())
    }

    fn started() -> Controller {
        let mut c = Controller::new();
        c.handle(Input::Toggle, Instant::now());
        c
    }

    #[test]
    fn toggle_starts_and_stops_listening() {
        let mut c = Controller::new();
        let on = c.handle(Input::Toggle, Instant::now());
        assert_eq!(on[0], Effect::Listen(true));
        assert!(c.listening());
        let off = c.handle(Input::Toggle, Instant::now());
        assert_eq!(off[0], Effect::Listen(false));
        assert!(!c.listening());
    }

    #[test]
    fn listening_continues_across_commands_until_dismissed() {
        let mut c = started();
        for phrase in ["new tab", "open Claude Duet", "what is the weather in Sydney"] {
            let fx = heard(&mut c, phrase);
            assert!(fx.iter().any(|e| matches!(e, Effect::Heard(_))));
            assert!(!fx.contains(&Effect::Listen(false)), "{phrase} must not stop listening");
            assert!(c.listening());
        }
        let fx = heard(&mut c, "Dismiss Jarvis.");
        assert!(fx.contains(&Effect::Listen(false)));
        assert!(!c.listening());
    }

    #[test]
    fn you_are_dismissed_also_ends_it() {
        let mut c = started();
        let fx = heard(&mut c, "you are dismissed");
        assert!(fx.contains(&Effect::Listen(false)));
        assert!(!c.listening());
    }

    #[test]
    fn instant_commands_run_before_claude() {
        let mut c = started();
        let fx = heard(&mut c, "Open Claude Duet.");
        assert!(fx.iter().any(|e| matches!(e, Effect::Fast(f, _) if f.said == "opened Claude")));
        assert!(!fx.iter().any(|e| matches!(e, Effect::Claude(_))));
        let fx = heard(&mut c, "find the cheapest flight to Melbourne next week and book it");
        assert!(fx.iter().any(|e| matches!(e, Effect::Claude(_))));
        assert!(!fx.iter().any(|e| matches!(e, Effect::Fast(..))));
    }

    #[test]
    fn reopen_after_close_uses_the_remembered_count() {
        let mut c = started();
        let fx = heard(&mut c, "close three tabs");
        let Some(Effect::Fast(fast, _)) = fx.into_iter().find(|e| matches!(e, Effect::Fast(..))) else {
            panic!("close three tabs should be instant");
        };
        c.handle(Input::FastDone(fast), Instant::now());
        let fx = heard(&mut c, "reopen");
        assert!(fx.iter().any(|e| matches!(e, Effect::Fast(f, _) if f.said == "reopened 3 tabs")));
    }

    #[test]
    fn a_missed_launch_falls_back_to_claude() {
        let mut c = started();
        let fx = c.handle(Input::FastMissed("open blender".into()), Instant::now());
        assert_eq!(fx, vec![Effect::Claude("open blender".into())]);
    }

    #[test]
    fn speech_heard_while_not_listening_is_ignored() {
        let mut c = Controller::new();
        assert!(heard(&mut c, "close tab").is_empty());
        let mut c = started();
        heard(&mut c, "dismiss jarvis");
        assert!(heard(&mut c, "close tab").is_empty());
    }

    #[test]
    fn bare_stop_halts_the_task_but_keeps_listening() {
        let mut c = started();
        let fx = heard(&mut c, "Stop.");
        assert!(fx.contains(&Effect::StopTask));
        assert!(c.listening());
    }

    #[test]
    fn junk_does_nothing() {
        let mut c = started();
        let fx = heard(&mut c, "[BLANK_AUDIO]");
        assert!(!fx.iter().any(|e| matches!(e, Effect::Fast(..) | Effect::Claude(_) | Effect::Heard(_))));
    }

    #[test]
    fn a_mic_failure_stops_listening_and_says_why() {
        let mut c = started();
        let fx = c.handle(Input::Voice(VoiceEvent::Mic("no microphone".into())), Instant::now());
        assert!(fx.contains(&Effect::Listen(false)));
        let Some(Effect::View(v)) = fx.into_iter().rev().find(|e| matches!(e, Effect::View(_))) else {
            panic!()
        };
        assert_eq!(v.note.as_deref(), Some("no microphone"));
        assert!(!v.listening);
    }

    // ---- item 2: one box for talk or type
    #[test]
    fn ctrl_d_switches_between_voice_and_typing_and_the_mic_follows() {
        let mut c = started();
        let fx = c.handle(Input::SwitchMode, Instant::now());
        assert!(c.typing());
        assert!(fx.contains(&Effect::Mic(false)) && fx.contains(&Effect::Mode(true)));
        let fx = c.handle(Input::SwitchMode, Instant::now());
        assert!(!c.typing());
        assert!(fx.contains(&Effect::Mic(true)) && fx.contains(&Effect::Mode(false)));
    }

    #[test]
    fn planted_ctrl_d_with_the_box_closed_does_nothing() {
        let mut c = Controller::new();
        assert!(c.handle(Input::SwitchMode, Instant::now()).is_empty());
        assert!(!c.typing());
    }

    #[test]
    fn typed_words_go_to_claude_then_the_box_closes_but_remembers_typing() {
        let mut c = started();
        c.handle(Input::SwitchMode, Instant::now());
        let fx = c.handle(Input::Typed("make it bold too".into()), Instant::now());
        assert!(fx.contains(&Effect::Claude("make it bold too".into())));
        assert!(fx.contains(&Effect::Listen(false)) && !c.listening());
        let fx = c.handle(Input::Toggle, Instant::now());
        assert!(fx.contains(&Effect::Mode(true)) && fx.contains(&Effect::Mic(false)), "reopens to typing, mic stays off");
    }

    #[test]
    fn speech_that_arrives_while_typing_is_dropped() {
        let mut c = started();
        c.handle(Input::SwitchMode, Instant::now());
        assert!(heard(&mut c, "open the calendar").is_empty());
    }

    #[test]
    fn summon_listens_and_never_toggles_off_then_escape_dismisses() {
        let mut c = Controller::new();
        let now = Instant::now();
        let fx = c.handle(Input::Summon, now);
        assert!(fx.contains(&Effect::Listen(true)));
        assert!(c.handle(Input::Summon, now).iter().all(|e| *e != Effect::Listen(false)));
        let fx = c.handle(Input::Dismiss, now);
        assert!(fx.contains(&Effect::Listen(false)) && fx.contains(&Effect::Dismissed));
        assert!(fx.contains(&Effect::Heard("Dismissed".into())));
        // 1.6.29 (Joel 21 Dec 2026 5:28pm): Escape or Hide while not listening still takes Jarvis off the screen.
        assert_eq!(c.handle(Input::Dismiss, now), vec![Effect::Dismissed]);
    }

    #[test]
    fn escape_closes_the_box() {
        let mut c = started();
        let fx = c.handle(Input::Close, Instant::now());
        assert!(fx.contains(&Effect::Listen(false)) && !c.listening());
    }

    // ---- item 3: act while the person is still talking
    fn partial(c: &mut Controller, text: &str, at: Instant) -> Vec<Effect> {
        c.handle(Input::Voice(VoiceEvent::Partial(text.into())), at)
    }

    // Suite K2/K7/K1 (19 Dec 2026): a misheard first reading cut the agreed words mid-phrase and Claude acted on them.
    #[test]
    fn cut_phrase_never_starts_a_task_and_the_newest_finished_sentence_does() {
        for (first, second) in [
            ("Draw a rocket with a red button.", "Draw a rocket with a red body and blue fins."),
            ("Draw a green circle in the description.", "Draw a green circle in the middle of the screen."),
        ] {
            let mut c = started();
            let t = Instant::now();
            c.handle(Input::Voice(VoiceEvent::Hearing), t);
            partial(&mut c, first, t);
            let fx = partial(&mut c, second, t);
            let tasks: Vec<_> = fx.iter().filter_map(|e| if let Effect::Claude(x) = e { Some(x.clone()) } else { None }).collect();
            assert_eq!(tasks.len(), 1, "{second}: {fx:?}");
            assert_eq!(tokens(&tasks[0]).len(), tokens(second).len(), "{second}: started on {:?}", tasks[0]);
        }
        // 1.5.16: the same cut phrase as a find-on-page runs locally on the grown sentence, both tabs, no Claude.
        let mut c = started();
        let t = Instant::now();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        assert!(partial(&mut c, "Scroll down to the recipe.", t).is_empty());
        let fx = partial(&mut c, "Scroll down to the recipe on both tabs.", t);
        assert!(fx.iter().any(|e| matches!(e, Effect::Fast(f, _) if f.actions.len() == 9)), "{fx:?}");
        assert!(!fx.iter().any(|e| matches!(e, Effect::Claude(_))), "{fx:?}");
        // planted: the newest reading is not a finished sentence -> wait for more
        let mut c = started();
        let t = Instant::now();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        partial(&mut c, "Draw a rocket with a red button.", t);
        assert!(partial(&mut c, "Draw a rocket with a red body and", t).iter().all(|e| !matches!(e, Effect::Claude(_))));
    }

    #[test]
    fn early_tail_reading_never_confirms_a_launch() {
        let mut c = started();
        let t = Instant::now();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        let fx = c.handle(Input::Voice(VoiceEvent::Tail("Open Instagram.".into())), t);
        assert!(fx.iter().all(|e| !matches!(e, Effect::Fast(..) | Effect::Claude(_))), "{fx:?}");
        let fx = partial(&mut c, "Open Instagram.", t);
        assert!(fx.iter().all(|e| !matches!(e, Effect::Fast(..) | Effect::Claude(_))), "tail + interim must not launch: {fx:?}");
        let fx = partial(&mut c, "Open Instagram.", t);
        assert!(fx.iter().any(|e| matches!(e, Effect::Fast(..))), "two interims confirm: {fx:?}");
    }

    #[test]
    fn instant_fragment_then_reflex() {
        // 1.5.19 K12 runs 1 and 3: Ctrl+T ran at the first pause; the full sentence at the next pause was ignored until the final.
        let mut c = started();
        let t = Instant::now();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        let fx = c.handle(Input::Voice(VoiceEvent::Tail("Open a new tab.".into())), t);
        assert!(fx.iter().any(|e| matches!(e, Effect::Fast(..))), "{fx:?}");
        let fx = c.handle(Input::Voice(VoiceEvent::Tail("Open a new tab and go to Wikipedia.org.".into())), t);
        assert!(fx.iter().any(|e| matches!(e, Effect::Claude(_))), "the reflex goes on at the second pause: {fx:?}");
        let fx = c.handle(Input::Voice(VoiceEvent::Heard("Open a new tab and go to Wikipedia.org.".into())), t);
        assert!(fx.iter().all(|e| !matches!(e, Effect::Fast(..) | Effect::Claude(_))), "the final adds nothing: {fx:?}");
        // a fragment followed by a change of mind or a non-reflex stays with the final
        let mut c = started();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        c.handle(Input::Voice(VoiceEvent::Tail("Open a new tab.".into())), t);
        let fx = c.handle(Input::Voice(VoiceEvent::Tail("Open a new tab, actually no.".into())), t);
        assert!(fx.iter().all(|e| !matches!(e, Effect::Fast(..) | Effect::Claude(_))), "{fx:?}");
    }

    #[test]
    fn a_change_of_mind_reading_never_acts_early() {
        let mut c = started();
        let t = Instant::now();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        for _ in 0..2 {
            let fx = partial(&mut c, "Open Instagram, actually no.", t);
            assert!(fx.iter().all(|e| !matches!(e, Effect::Fast(..) | Effect::Claude(_))), "{fx:?}");
        }
        let fx = c.handle(Input::Voice(VoiceEvent::Tail("Open Instagram, actually no.".into())), t);
        assert!(fx.iter().all(|e| !matches!(e, Effect::Fast(..) | Effect::Claude(_))), "{fx:?}");
    }

    #[test]
    fn a_task_starts_from_the_stable_words_and_the_final_adds_only_the_rest() {
        let mut c = started();
        let t = Instant::now();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        assert!(partial(&mut c, "Find the cheapest flight to Mel", t).iter().all(|e| !matches!(e, Effect::Claude(_))));
        // 1.5.1: the agreed words ("...flight to") stop mid-phrase, so nothing starts until a finished reading.
        assert!(partial(&mut c, "Find the cheapest flight to Melbourne next", t).iter().all(|e| !matches!(e, Effect::Claude(_))));
        let fx = partial(&mut c, "Find the cheapest flight to Melbourne next", t);
        assert!(fx.contains(&Effect::Claude("Find the cheapest flight to Melbourne next".into())), "{fx:?}");
        // more partials after the start never start anything else
        assert!(partial(&mut c, "Find the cheapest flight to Melbourne next week and", t).is_empty());
        let fx = heard(&mut c, "Find the cheapest flight to Melbourne next week and book it.");
        let tasks: Vec<_> = fx.iter().filter(|e| matches!(e, Effect::Claude(_))).collect();
        assert_eq!(tasks, vec![&Effect::Claude(super::refine_note("Find the cheapest flight to Melbourne next week and book it.", "week and book it."))]);
    }

    // Jarvis 1.3.0: a complete reflex in an interim reading acts at once; the final adds nothing. Planted: a
    // half reflex ("go to Mr Beast on") neither acts nor starts a Claude task from its first words.
    #[test]
    fn a_complete_reflex_acts_on_the_first_reading_and_a_half_one_waits() {
        let mut c = started();
        let t = Instant::now();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        assert!(partial(&mut c, "Go to Mr Beast on", t).is_empty());
        assert!(partial(&mut c, "Go to Mr Beast on Inst", t).is_empty());
        let fx = partial(&mut c, "Go to Mr Beast on Instagram", t);
        assert!(fx.contains(&Effect::Claude("Go to Mr Beast on Instagram".into())), "{fx:?}");
        let fx = heard(&mut c, "Go to Mr Beast on Instagram.");
        assert!(!fx.iter().any(|e| matches!(e, Effect::Claude(_) | Effect::Fast(..))), "{fx:?}");
        // more words after the reflex: the whole sentence goes to Claude
        let mut c = started();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        assert!(partial(&mut c, "Go to Mr Beast on Instagram", t).iter().any(|e| matches!(e, Effect::Claude(_))));
        let fx = heard(&mut c, "Go to Mr Beast on Instagram and follow him.");
        assert!(fx.contains(&Effect::Claude("Go to Mr Beast on Instagram and follow him.".into())), "{fx:?}");
    }

    // Jarvis 1.4.0: the reading at the first pause starts a Claude task with the whole sentence; the final
    // adds nothing when it says the same (even split differently), only new words when they carried on.
    #[test]
    fn a_scroll_task_scrolls_at_once_then_claude_plans_the_rest() {
        let mut c = started();
        let t = Instant::now();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        // 1.5.16: "scroll down to the recipe ..." is a local find-on-page now; a scroll task that is not a find keeps the lead-in.
        let fx = tail(&mut c, "Scroll down until you see the comments.", t);
        let fast = fx.iter().position(|e| matches!(e, Effect::Fast(f, _) if f.actions == vec![FastAction::Scroll { up: false, amount: 3 }]));
        let claude = fx.iter().position(|e| matches!(e, Effect::Claude(_)));
        assert!(fast.is_some() && claude.is_some() && fast < claude, "{fx:?}");
        assert!(scroll_lead_in("Open the recipe page and scroll down.").is_none());
        assert!(scroll_lead_in("Scroll down.").is_none());
    }

    fn tail(c: &mut Controller, text: &str, at: Instant) -> Vec<Effect> {
        c.handle(Input::Voice(VoiceEvent::Tail(text.into())), at)
    }

    #[test]
    fn a_late_final_after_the_next_sentence_began_does_not_start_the_task_again() {
        let t = Instant::now();
        let mut c = started();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        let fx = tail(&mut c, "I want you to draw something.", t);
        assert!(fx.iter().any(|e| matches!(e, Effect::Claude(_))), "{fx:?}");
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        let fx = heard(&mut c, "I want you to draw something.");
        assert!(!fx.iter().any(|e| matches!(e, Effect::Claude(_))), "the late final of the same sentence: {fx:?}");
        // planted: a genuinely new sentence still goes through
        let fx = heard(&mut c, "Ask me what to draw first.");
        assert!(fx.iter().any(|e| matches!(e, Effect::Claude(_))), "{fx:?}");
    }

    #[test]
    fn a_changed_mind_or_looping_first_reading_waits_for_the_final() {
        let t = Instant::now();
        for reading in [
            "Open Instagram, actually no. Open Instagram, open Instagram, open Instagram, open Instagram",
            "Find a chocolate cake recipe, actually make it a cookie recipe",
            "Open the news site and the weather site instead of the blog",
        ] {
            let mut c = started();
            c.handle(Input::Voice(VoiceEvent::Hearing), t);
            let fx = tail(&mut c, reading, t);
            assert!(!fx.iter().any(|e| matches!(e, Effect::Claude(_))), "{reading}: {fx:?}");
            let fx = heard(&mut c, "Open Instagram. Actually no. Open YouTube.");
            assert!(fx.iter().any(|e| matches!(e, Effect::Claude(_) | Effect::Fast(..))), "the final starts it: {fx:?}");
        }
        assert!(unsure_early_reading("open chrome. open chrome. open chrome."));
        assert!(unsure_early_reading("Open a new tab. Open open"));
        assert!(!unsure_early_reading("Find a chocolate cake recipe and a cookie recipe, open each in its own tab"));
    }

    #[test]
    fn a_claude_task_starts_at_the_first_pause_with_the_whole_sentence() {
        let mut c = started();
        let t = Instant::now();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        assert!(partial(&mut c, "Open the Instagram page of Mr", t).is_empty());
        let fx = tail(&mut c, "Open the Instagram page of MrBeast, then scroll down a little.", t);
        assert!(fx.contains(&Effect::Claude("Open the Instagram page of MrBeast, then scroll down a little.".into())), "{fx:?}");
        let fx = heard(&mut c, "Open the Instagram page of Mr Beast, then scroll down a little.");
        assert!(!fx.iter().any(|e| matches!(e, Effect::Claude(_))), "same words again must not start or steer: {fx:?}");
        // carried on after the pause: only the new words join the running task
        let mut c = started();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        tail(&mut c, "Draw a red rocket on the screen", t);
        let fx = heard(&mut c, "Draw a red rocket on the screen with blue fins.");
        let tasks: Vec<_> = fx.iter().filter(|e| matches!(e, Effect::Claude(_))).collect();
        assert_eq!(tasks, vec![&Effect::Claude(super::refine_note("Draw a red rocket on the screen with blue fins.", "with blue fins."))]);
        // 1.6.9 (Joel 20 Dec 2026: the message went with only its first sentence): a dictated message never starts at a
        // pause; the whole message goes in once, at the end.
        let mut c = started();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        assert!(!tail(&mut c, "Message Alan on Discord", t).iter().any(|e| matches!(e, Effect::Claude(_))));
        let fx = heard(&mut c, "Message Alan on Discord saying the build is done.");
        let tasks: Vec<_> = fx.iter().filter(|e| matches!(e, Effect::Claude(_))).collect();
        assert_eq!(tasks, vec![&Effect::Claude("Message Alan on Discord saying the build is done.".into())]);
    }

    #[test]
    fn a_misheard_first_pause_gives_way_to_the_instant_command_the_final_hears() {
        let mut c = started();
        let t = Instant::now();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        let fx = tail(&mut c, "Find the cheapest notes", t);
        assert!(fx.iter().any(|e| matches!(e, Effect::Claude(_))), "{fx:?}");
        let fx = heard(&mut c, "Open Notepad.");
        assert!(fx.contains(&Effect::StopTask), "{fx:?}");
        assert!(fx.iter().any(|e| matches!(e, Effect::Fast(..))), "{fx:?}");
        assert!(!fx.iter().any(|e| matches!(e, Effect::Claude(_))), "{fx:?}");
    }

    #[test]
    fn a_reading_that_lands_after_the_final_never_starts_the_task_again() {
        let mut c = started();
        let t = Instant::now();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        tail(&mut c, "Open the Instagram page of Mr Beast.", t);
        heard(&mut c, "Open the Instagram page of MrBeast, then scroll down a little.");
        // planted: the fast reader's late reading of the same sentence
        let fx = tail(&mut c, "Open the Instagram page of MrBeast, then scroll down a little.", t);
        assert!(!fx.iter().any(|e| matches!(e, Effect::Claude(_))), "{fx:?}");
        assert!(partial(&mut c, "Open the Instagram page of MrBeast, then scroll down a little.", t).is_empty());
        // the next sentence starts fresh
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        assert!(tail(&mut c, "Draw a red rocket on the screen", t).iter().any(|e| matches!(e, Effect::Claude(_))));
    }

    #[test]
    fn planted_a_pause_mid_phrase_or_a_short_reading_waits_for_the_final() {
        let t = Instant::now();
        for said in ["Open Spotify and", "Message Alan about the", "Open Notepad", "um"] {
            let mut c = started();
            c.handle(Input::Voice(VoiceEvent::Hearing), t);
            assert!(!tail(&mut c, said, t).iter().any(|e| matches!(e, Effect::Claude(_))), "{said}");
        }
        // a reflex at the pause is still a reflex, never a Claude task
        let mut c = started();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        let fx = tail(&mut c, "Go to Mr Beast on Instagram", t);
        assert!(fx.contains(&Effect::Claude("Go to Mr Beast on Instagram".into())), "{fx:?}");
        assert_eq!(c.early.acted, Acted::Instant(tokens("Go to Mr Beast on Instagram")));
    }

    #[test]
    fn the_final_alone_is_still_one_task_when_nothing_started_early() {
        let mut c = started();
        let fx = heard(&mut c, "Find the cheapest flight to Melbourne next week.");
        assert_eq!(fx.iter().filter(|e| matches!(e, Effect::Claude(_))).count(), 1);
    }

    #[test]
    fn planted_a_short_or_changing_sentence_does_not_start_early() {
        let mut c = started();
        let t = Instant::now();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        for p in ["what time", "what time is", "what time is it"] {
            assert!(partial(&mut c, p, t).is_empty(), "{p}");
        }
        let fx = heard(&mut c, "What time is it?");
        assert_eq!(fx.iter().filter(|e| matches!(e, Effect::Claude(_))).count(), 1);
    }

    #[test]
    fn change_of_mind_stops_before_the_sentence_ends() {
        let mut c = started();
        let t = Instant::now();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        assert!(partial(&mut c, "Actually, don't do", t).contains(&Effect::StopTask));
        let fx = heard(&mut c, "Actually, don't do that.");
        assert!(!fx.contains(&Effect::StopTask), "{fx:?}");
        let mut c = started();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        assert!(partial(&mut c, "No, don't do", t).contains(&Effect::StopTask));
        let fx = heard(&mut c, "No, don't do that, open YouTube.");
        assert!(fx.iter().any(|e| matches!(e, Effect::Fast(..) | Effect::Claude(_))), "{fx:?}");
    }

    #[test]
    fn stop_acts_on_the_first_reading_and_the_final_does_not_stop_twice() {
        let mut c = started();
        let t = Instant::now();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        assert!(partial(&mut c, "Stop", t).contains(&Effect::StopTask));
        let fx = heard(&mut c, "Stop.");
        assert!(!fx.contains(&Effect::StopTask));
    }

    #[test]
    fn a_key_command_runs_on_the_first_reading_and_not_again_at_the_end() {
        let mut c = started();
        let t = Instant::now();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        assert!(partial(&mut c, "Close three tabs", t).iter().any(|e| matches!(e, Effect::Fast(..))));
        let fx = heard(&mut c, "Close three tabs.");
        assert!(!fx.iter().any(|e| matches!(e, Effect::Fast(..) | Effect::Claude(_))));
    }

    // ---- item 4: ignore talk not meant for Jarvis
    fn late_utterance(c: &mut Controller, text: &str) -> Vec<Effect> {
        let t = Instant::now() + Duration::from_secs(20);
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        c.handle(Input::Voice(VoiceEvent::Heard(text.into())), t + Duration::from_secs(4))
    }

    #[test]
    fn background_talk_is_ignored_with_a_note_and_starts_nothing() {
        let mut c = started();
        let fx = late_utterance(&mut c, "Yeah so I told her the meeting moved to Thursday afternoon.");
        assert!(fx.contains(&Effect::Note(IGNORED_NOTE.into())));
        assert!(!fx.iter().any(|e| matches!(e, Effect::Claude(_) | Effect::Fast(..))));
    }

    #[test]
    fn planted_a_clear_command_is_never_ignored() {
        let mut c = started();
        let fx = late_utterance(&mut c, "Open the calendar and add lunch with Sam at noon.");
        assert!(fx.iter().any(|e| matches!(e, Effect::Claude(_))));
        assert!(!fx.contains(&Effect::Note(IGNORED_NOTE.into())));
    }

    #[test]
    fn speech_in_the_first_three_seconds_the_name_stop_and_instants_are_never_ignored() {
        let mut c = started();
        let fx = heard(&mut c, "She said she is coming over tomorrow.");
        assert!(fx.iter().any(|e| matches!(e, Effect::Claude(_))), "grace period");
        let mut c = started();
        assert!(late_utterance(&mut c, "Hey Jarvis she said she is coming over").iter().any(|e| matches!(e, Effect::Claude(_))));
        let mut c = started();
        assert!(late_utterance(&mut c, "Stop.").contains(&Effect::StopTask));
        let mut c = started();
        assert!(late_utterance(&mut c, "new tab").iter().any(|e| matches!(e, Effect::Fast(..))));
    }

    #[test]
    fn whisper_doubt_ignores_chatter_but_not_the_name() {
        let mut c = started();
        let t = Instant::now() + Duration::from_secs(20);
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        let fx = c.handle(Input::Voice(VoiceEvent::Unsure("so that is what happened".into())), t);
        assert!(fx.contains(&Effect::Note(IGNORED_NOTE.into())));
        let fx = c.handle(Input::Voice(VoiceEvent::Unsure("Jarvis please help me find the mail".into())), t);
        assert!(fx.iter().any(|e| matches!(e, Effect::Claude(_) | Effect::Fast(..))));
    }
    #[test]
    fn find_on_page_acts_at_the_pause_without_claude_and_only_once() {
        let t = Instant::now();
        let mut c = started();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        // a live reading of the first half never acts: "on both tabs" may still come
        assert!(partial(&mut c, "Scroll down to the recipe.", t).is_empty());
        let fx = tail(&mut c, "Scroll down to the recipe on both tabs.", t);
        assert!(fx.iter().any(|e| matches!(e, Effect::Fast(f, _) if f.actions.len() == 9)), "{fx:?}");
        assert!(!fx.iter().any(|e| matches!(e, Effect::Claude(_))), "{fx:?}");
        // the final reading of the same sentence does nothing more
        let fx = heard(&mut c, "Scroll down to the recipe on both tabs.");
        assert!(!fx.iter().any(|e| matches!(e, Effect::Fast(..) | Effect::Claude(_))), "{fx:?}");
        // planted: a Claude task at the pause still goes to Claude
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        let fx = tail(&mut c, "Find the cheapest flight to Melbourne next week.", t);
        assert!(fx.iter().any(|e| matches!(e, Effect::Claude(_))), "{fx:?}");
    }


    #[test]
    fn do_that_again_asks_the_app_and_a_replay_acts_like_new_words() {
        let mut c = Controller::new();
        let now = Instant::now();
        c.handle(Input::Toggle, now);
        let fx = c.handle(Input::Typed("do that again".into()), now);
        assert!(fx.contains(&Effect::Again), "{fx:?}");
        assert!(!fx.iter().any(|e| matches!(e, Effect::Claude(_))));
        let fx = c.handle(Input::Replay("make a spreadsheet of my week".into()), now);
        assert!(fx.contains(&Effect::Claude("make a spreadsheet of my week".into())), "{fx:?}");
    }

    #[test]
    fn points_ahead_setup_sentences_wait_for_the_rest_on_any_subject() {
        for t in ["Draw on the screen the answer to this question.", "Show me the answer to my question.",
            "Here's what I want you to draw:", "Make a chart of the following.", "I have a question about the stock price.",
            "Work this out for me."] {
            assert!(points_ahead(t), "{t}");
        }
        // Planted: complete requests on several subjects still start at once.
        for t in ["Draw the weather in Bondi tomorrow at 7am.", "Draw a dragon breathing blue fire.", "Open YouTube.",
            "What's the traffic on the M5 at 5pm?", "Is it warm enough for the beach in Bondi tomorrow at 7am?"] {
            assert!(!points_ahead(t), "{t}");
        }
    }

    #[test]
    fn points_ahead_never_starts_at_the_pause() {
        let t = Instant::now();
        let mut c = started();
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        let fx = tail(&mut c, "Draw on the screen the answer to this question.", t);
        assert!(!fx.iter().any(|e| matches!(e, Effect::Claude(_))), "{fx:?}");
        // The set-up sentence closes on its own: it waits and joins the question that follows (one task, the whole ask).
        let fx = heard(&mut c, "Draw on the screen the answer to this question.");
        assert!(!fx.iter().any(|e| matches!(e, Effect::Claude(_))), "{fx:?}");
        c.handle(Input::Voice(VoiceEvent::Hearing), t);
        let fx = heard(&mut c, "Is it warm enough to go to the beach in Bondi tomorrow at 7am?");
        assert!(fx.contains(&Effect::Claude("Draw on the screen the answer to this question. Is it warm enough to go to the beach in Bondi tomorrow at 7am?".into())), "{fx:?}");
    }
}