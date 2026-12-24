//! 1.6.44 idea 34 (Joel 21 Dec 2026): "reply to this" / "draft a reply to this". Jarvis reads the message in front of the
//! person (on screen, or what they copied), drafts a short plain reply in Joel's own style, shows it and reads it back.
//! It is NEVER sent unless the person then says the spoken word "send".
//!
//! FIX-CLASS reply-never-sent-without-spoken-send (1.6.44, Joel 21 Dec 2026: a drafted reply must wait for his word):
//! the only code that builds a send instruction is `Reply::step`, and only when (1) a draft is waiting, (2) the words are
//! exactly a send word ("send", "send it", "send that"), (3) they were SPOKEN (not typed, replayed, timed or from the
//! phone) and (4) they are a finished sentence, not an early reading of a longer one ("send Jon a message").
//! The draft instruction itself tells Claude not to send. OWNER: reply.rs TEST: cargo test --lib reply_

use std::sync::LazyLock;

use regex::Regex;

/// A draft waits this long for "send"; after that it is dropped (never sent late by surprise).
pub const DRAFT_LIFE_SECS: u64 = 15 * 60;

/// Longest draft read back and kept (characters).
const MAX_DRAFT: usize = 900;

static ASK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:jarvis|please|hey|ok|okay)\s+)*(?:(?:can|could|will|would) you\s+)?(?:(?:draft|write|compose|prepare|make|do)\s+(?:me\s+)?(?:a\s+|the\s+)?(?:quick\s+|short\s+)?(?:reply|response|answer)(?:\s+(?:back\s+)?(?:to|for)\s+(?:this|that|it)(?:\s+(?:message|email|e mail|mail|text|dm|one|chat|comment))?)?|(?:(?:reply|respond|answer)\s+(?:back\s+)?(?:to\s+)?(?:this|that|it)|(?:write|reply|respond)\s+back)(?:\s+(?:message|email|e mail|mail|text|dm|one|chat|comment))?)(?:\s+(?:for me|please|jarvis))*$").unwrap()
});
static SEND: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:jarvis|please|ok|okay|yes|yep|yeah|right|good|great|perfect|and)\s+)*(?:go ahead and\s+)?send(?:\s+(?:it|that|this|the reply|the message|my reply|reply|it now|it off))?(?:\s+(?:now|please|jarvis))*$").unwrap()
});
static DROP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:jarvis|please|ok|okay|no|nope|actually)\s+)*(?:(?:don'?t|do not)\s+send(?:\s+(?:it|that|this|the reply))?|cancel(?:\s+(?:the|that|this|my))?\s+(?:reply|draft)|(?:scrap|scratch|discard|delete|bin)\s+(?:the|that|this|my)\s+(?:reply|draft)|never ?mind the reply)(?:\s+(?:please|jarvis))*$").unwrap()
});

fn normal(text: &str) -> String {
    crate::voice::phrase::norm(text)
}

/// "reply to this", "draft a reply to this message", "write back": a request to draft a reply to what is on screen.
pub fn is_draft_ask(text: &str) -> bool {
    ASK.is_match(&normal(text))
}

/// Exactly the spoken word "send" (with filler around it), nothing longer.
pub fn is_send_word(text: &str) -> bool {
    SEND.is_match(&normal(text))
}

pub fn is_drop_word(text: &str) -> bool {
    DROP.is_match(&normal(text))
}

/// What Claude is told to do for a draft. It never sends: the words say so and nothing in it asks for a send.
pub fn draft_task() -> String {
    "Draft a reply to the message in front of the person, then STOP. Read the message on screen now (the open email, chat or comment). \
If no message is clearly on screen, use what they copied (the clipboard). Write the reply in the person's own voice: short, plain, \
friendly, Australian English, no exclamation marks, no emoji, no dashes, no sign-off unless the message had one, no filler like \"hope you are well\". \
Answer what was asked and nothing more. DO NOT send it: do not click Send, do not press Enter or Ctrl+Enter, do not type into the reply box. \
Only reply with the draft, exactly like this: DRAFT: <<<the reply text>>>. If you cannot see a message, say so in one short line and write no draft."
        .to_string()
}

/// Goes with a "send" that reaches Claude, when no draft is waiting: it still remembers earlier drafts.
pub const SEND_NOTE: &str = "\n[No drafted reply is waiting: an earlier one was sent or dropped, so never paste or send its words. Send only what is already typed in the message in front of the person. If nothing is typed there, send nothing and say so.]";

/// The instruction that actually sends. Built in exactly one place, and only after a spoken "send".
fn send_task(draft: &str) -> String {
    format!(
        "The person said \"send\". Put this reply into the reply box of the message in front of them, exactly as written, and send it \
(press the Send button, or Ctrl+Enter if there is no button). Do not change the words. Then say \"Sent.\" and nothing else. Reply text: <<<{draft}>>>"
    )
}

/// What the person's words do to the draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Not about a reply: go on as usual.
    None,
    /// Draft one: run this task (it sends nothing).
    Draft(String),
    /// The person said "send": run this task (it sends the waiting draft).
    Send(String),
    /// The draft was dropped; say this.
    Dropped(String),
    /// "send" with nothing waiting; say this and send nothing.
    NothingToSend(String),
}

#[derive(Debug, Default)]
pub struct Reply {
    /// A draft task is running.
    drafting: bool,
    /// The draft waiting for "send", and when it was made (unix seconds).
    draft: Option<(String, u64)>,
}

impl Reply {
    pub fn drafting(&self) -> bool {
        self.drafting
    }

    /// Stopped, or something else was asked: nothing is being drafted and no draft waits. A draft left armed would be
    /// sent by a later "send" into whatever message is in front by then.
    pub fn cancel(&mut self) {
        self.drafting = false;
        self.draft = None;
    }

    /// The waiting draft only (a quick local action moved on; a draft still being written carries on).
    pub fn drop_draft(&mut self) {
        self.draft = None;
    }

    pub fn waiting(&self) -> bool {
        self.draft.is_some()
    }

    /// THE gate. `spoken`: came from the microphone (not typed, replayed, timed or from the phone). `final_reading`: a
    /// finished sentence, not an early reading of one still being said.
    pub fn step(&mut self, text: &str, spoken: bool, final_reading: bool, now: u64) -> Step {
        if let Some((_, at)) = &self.draft
            && now.saturating_sub(*at) > DRAFT_LIFE_SECS
        {
            self.draft = None;
        }
        if is_draft_ask(text) {
            self.draft = None;
            self.drafting = true;
            return Step::Draft(draft_task());
        }
        if is_drop_word(text) && (self.draft.is_some() || self.drafting) {
            self.draft = None;
            self.drafting = false;
            return Step::Dropped("Draft dropped, nothing sent.".into());
        }
        if is_send_word(text) {
            // Only a draft that is waiting can ever be sent, and only on the spoken word.
            if !spoken || !final_reading {
                return Step::None;
            }
            return match self.draft.take() {
                Some((draft, _)) => Step::Send(send_task(&draft)),
                None => {
                    if self.drafting {
                        Step::NothingToSend("Still drafting. Say send when you hear it.".into())
                    } else {
                        Step::None
                    }
                }
            };
        }
        Step::None
    }

    /// The draft task finished with this reply. Returns the draft to show and read back (it is now waiting for "send"), or
    /// the plain reply when Claude wrote no draft.
    pub fn finished(&mut self, reply: &str, now: u64) -> Option<String> {
        if !self.drafting {
            return None;
        }
        self.drafting = false;
        match extract(reply) {
            Some(draft) => {
                self.draft = Some((draft.clone(), now));
                Some(format!("Draft: {draft} Say send to send it."))
            }
            None => None,
        }
    }

    /// The draft waiting, if any (for the screen).
    pub fn draft(&self) -> Option<&str> {
        self.draft.as_ref().map(|(d, _)| d.as_str())
    }
}

/// The draft inside "DRAFT: <<<...>>>", tidied to Joel's style. None when there is no draft or it is empty.
pub fn extract(reply: &str) -> Option<String> {
    let start = reply.find("<<<")? + 3;
    let end = reply[start..].find(">>>")? + start;
    let draft = tidy(&reply[start..end]);
    (draft.split_whitespace().count() >= 2).then_some(draft)
}

/// Joel's style, enforced in code whatever Claude wrote: no exclamation marks, no emoji, no em or en dashes, short.
pub fn tidy(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '!' => out.push('.'),
            '\u{2014}' | '\u{2013}' => out.push_str(", "),
            c if (c as u32) >= 0x1F000 || (0x2600..=0x27BF).contains(&(c as u32)) || c == '\u{FE0F}' || c == '\u{200D}' => {}
            c => out.push(c),
        }
    }
    let out = out.replace("..", ".").replace(" ,", ",").replace(",,", ",");
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    out.chars().take(MAX_DRAFT).collect::<String>().trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_000_000;

    #[test]
    fn reply_asks_are_read() {
        for t in ["Reply to this", "reply to this.", "Jarvis, reply to this message", "Draft a reply to this", "draft a reply to this email", "Can you draft a reply?",
                  "write a reply to that", "respond to this", "write back", "Please draft a reply to this text"] {
            assert!(is_draft_ask(t), "{t}");
        }
        for t in ["reply to Jon saying yes", "reply all", "send a reply", "open my email", "I need to reply to Jon", "reply", "draft an email to Jon", "send"] {
            assert!(!is_draft_ask(t), "{t}");
        }
    }

    #[test]
    fn reply_send_words_are_exact() {
        for t in ["send", "Send.", "send it", "Send that", "yes send it", "okay, send", "Jarvis, send it now", "go ahead and send it", "send the reply"] {
            assert!(is_send_word(t), "{t}");
        }
        for t in ["send Jon a message", "send the report to Alan", "don't send it", "send it to Jon", "do not send", "resend", "sending"] {
            assert!(!is_send_word(t), "{t}");
        }
    }

    /// FIX-CLASS reply-never-sent-without-spoken-send: every way of getting a send step, but the one right way, gives none.
    #[test]
    fn reply_never_sent_without_spoken_send() {
        // 1. Nothing drafted: "send" in any form issues no send step.
        let mut r = Reply::default();
        for spoken in [true, false] {
            for fin in [true, false] {
                assert!(!matches!(r.step("send", spoken, fin, NOW), Step::Send(_)), "no draft");
            }
        }
        // 2. Asking for a draft issues a draft task that itself carries no send step.
        let Step::Draft(task) = r.step("reply to this", true, true, NOW) else { panic!("draft") };
        assert!(task.contains("DO NOT send") && !task.contains("Put this reply into the reply box"), "{task}");
        // 3. Still drafting, "send" sends nothing.
        assert!(!matches!(r.step("send", true, true, NOW), Step::Send(_)));
        // 4. A draft arrives: it waits.
        let said = r.finished("DRAFT: <<<Hi Sam, Friday lunch works for me! See you at 12.>>>", NOW).expect("draft");
        assert!(said.contains("Friday lunch works for me. See you at 12.") && said.ends_with("Say send to send it."), "{said}");
        assert!(r.waiting());
        // 5. A draft waits: every non-spoken or unfinished or different words give no send step.
        for (t, spoken, fin) in [("send", false, true), ("send", true, false), ("send Jon a message", true, true), ("ok", true, true), ("sounds good", true, true),
                                 ("reply to this", true, true), ("open Chrome", true, true), ("don't send it", true, true)] {
            let mut r2 = Reply::default();
            r2.step("reply to this", true, true, NOW);
            r2.finished("DRAFT: <<<Hi Sam, Friday works.>>>", NOW);
            let s = r2.step(t, spoken, fin, NOW + 5);
            assert!(!matches!(s, Step::Send(_)), "{t} {spoken} {fin}: {s:?}");
        }
        // 6. A draft that sat too long is never sent late.
        let mut r3 = Reply::default();
        r3.step("reply to this", true, true, NOW);
        r3.finished("DRAFT: <<<Hi Sam, Friday works.>>>", NOW);
        assert!(!matches!(r3.step("send", true, true, NOW + DRAFT_LIFE_SECS + 1), Step::Send(_)));
        // 7. The one way: a spoken, finished "send" with a draft waiting. It sends once only.
        let Step::Send(task) = r.step("Send it.", true, true, NOW + 30) else { panic!("send") };
        assert!(task.contains("<<<Hi Sam, Friday lunch works for me. See you at 12.>>>") && task.contains("send it"), "{task}");
        assert!(!matches!(r.step("send", true, true, NOW + 31), Step::Send(_)), "a second send finds nothing");
    }

    #[test]
    fn reply_drop_words_drop_the_draft() {
        let mut r = Reply::default();
        r.step("draft a reply to this", true, true, NOW);
        r.finished("DRAFT: <<<Hi Sam, Friday works.>>>", NOW);
        assert!(matches!(r.step("don't send it", true, true, NOW + 1), Step::Dropped(_)));
        assert!(!r.waiting());
        assert!(!matches!(r.step("send", true, true, NOW + 2), Step::Send(_)));
    }

    #[test]
    fn reply_draft_is_in_joels_style() {
        assert_eq!(tidy("Great idea! See you there \u{1F600}\u{2014}thanks!!"), "Great idea. See you there, thanks.");
        let t = tidy("Sounds good \u{2013} Friday works!");
        assert!(!t.contains('!') && !t.contains('\u{2013}') && !t.contains('\u{2014}'), "{t}");
        assert!(extract("no draft here").is_none());
        assert!(extract("DRAFT: <<<ok>>>").is_none(), "one word is not a reply");
        assert!(draft_task().contains("no exclamation marks") && draft_task().contains("no emoji"));
        assert!(!draft_task().contains('\u{2014}') && !draft_task().contains('\u{2013}'));
    }
}
