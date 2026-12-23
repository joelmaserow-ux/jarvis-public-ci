//! Spoken-phrase matching. Pure functions, ported from the Python build (app/voice.py).

use std::sync::LazyLock;

use regex::Regex;

/// Whisper's well-known "heard nothing" outputs on silence and noise.
const JUNK: &[&str] = &["", "you", "thank you", "thanks for watching", "bye", "uh", "um", "hmm", "so", "okay"];

static DISMISS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"\bdismiss(ed)?\W+(j[ae]r?\W*v[aeiu]'?s|jarvis|jervis|travis|charvis)\b",
        r"\b(you\W*re|you are|your)\W+dismissed\b",
    ]
    .iter()
    .map(|p| Regex::new(p).unwrap())
    .collect()
});

static STOP: LazyLock<Regex> =
    // Jarvis 1.5.1 (Suite K5, Joel 19 Dec 2026 "change your mind during a message"): "actually, don't do that",
    // "never mind", "forget it" stop the running task locally in well under a second instead of a Claude round trip.
    // "undo that" is NOT here: it removes the last drawing (K7).
    LazyLock::new(|| Regex::new(r"^(?:(?:actually|no|wait|oh|jarvis|please|ok|okay)\W+)*(?:stop|cancel|stop stop|stop it|stop now|abort|halt|stop that|cancel that|(?:don'?t|do not) do (?:that|it|this)|never ?mind|forget (?:it|that|about it))(?:\W+(?:please|jarvis|then))*\W*$").unwrap());

// Jarvis 1.5.1 (Suite K6, Joel 19 Dec 2026: Resume did nothing and he had to say the task again): a bare spoken
// "pause" holds the running task on the laptop at once, and "resume" carries the SAME task on.
// 1.6.19 (Joel 20 Dec 2026, idea 9 "do that again"): repeat the last task at once, no new thinking.
static AGAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:(?:jarvis|ok|okay|please|and|now)\W+)*(?:do (?:that|it|this) again|again|repeat (?:that|it|the last (?:one|task))|same again|one more time|do the same(?: thing)? again)(?:\W+(?:please|jarvis))*\W*$").unwrap());
static PAUSE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:(?:jarvis|ok|okay|please)\W+)*(?:pause|pause it|pause that|hold on|hold it|pause for a sec(?:ond)?)(?:\W+(?:please|jarvis))*\W*$").unwrap());
static RESUME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:(?:jarvis|ok|okay|please)\W+)*(?:resume|resume it|carry on|continue|keep going|go on|unpause)(?:\W+(?:please|jarvis))*\W*$").unwrap());

/// Lowercase letters, apostrophes and single spaces only.
/// FIX-CLASS early-fragment-answered (1.6.28, Joel 21 Dec 2026 Bondi test: a task started on the fragment "So, what it?"
/// replied "Sorry sir, I only caught part of that" while he was still asking; "get rid of the cloud" got "didn't catch
/// that" first): Claude's reply that it did not hear the request, on any task, so the app can hold it while the rest
/// of the sentence is still coming. OWNER: voice/phrase.rs TEST: cargo test --lib unheard_reply_
pub fn unheard_reply(reply: &str) -> bool {
    let t = norm(reply);
    if t.is_empty() {
        return reply.trim().trim_matches(|c: char| c == '…' || c == '.').is_empty();
    }
    const SAID: &[&str] = &["didn't catch", "did not catch", "only caught part", "caught part of", "couldn't catch", "could not catch",
        "didn't hear", "did not hear", "couldn't hear", "missed the last part", "missed that", "only heard part", "cut off",
        "say that again", "could you repeat", "can you repeat", "please repeat", "come again"];
    SAID.iter().any(|w| t.contains(w)) && t.split(' ').count() <= 18
}

pub fn norm(text: &str) -> String {
    let lowered = text.to_lowercase().replace('\u{2019}', "'");
    let kept: String = lowered
        .chars()
        .map(|c| if c.is_ascii_lowercase() || c == '\'' { c } else { ' ' })
        .collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// "dismiss Jarvis", "you are dismissed" and the way Whisper tends to mishear them.
pub fn is_dismiss(text: &str) -> bool {
    let t = norm(text);
    DISMISS.iter().any(|p| p.is_match(&t))
}

/// A bare "stop": halts the running task, listening continues.
pub fn is_stop(text: &str) -> bool {
    STOP.is_match(&norm(text))
}

// Jarvis 1.6.5 (Suite K5 read 0.96-1.11 s on 1.5.31..1.6.4 against the 1 s bar: the stop waited for "that" to be read).
// An interim reading that is a change of mind plus "don't do" stops the running task before the sentence ends.
// Never on a finished sentence ("don't do that again tomorrow, open YouTube" stays a command); a task said after the
// stop in the same breath still runs from the final.
// OWNER: voice/phrase.rs TEST: cargo test --lib stop_start_reading
static STOP_START: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:(?:actually|no|wait|oh|ok|okay|jarvis)\W+)+(?:don'?t|do not)\W+do(?:\W+(?:that|it|this))?\W*$").unwrap());

// 1.6.24 (Suite K5 on 1.6.24 rep 1: Partial("Actually, don't") came 0.7 s before the pause read, then the stop waited for
// it, 0.96 s): while a task runs or just after an action, a change of mind cut at "don't" ("actually, don't", "no, don't",
// "wait, don't") stops it at once. Never with nothing running (then it may be the start of a command). Anything said
// after it in the same breath still runs from the final.
// OWNER: voice/phrase.rs TEST: cargo test --lib stop_bare_reading
static STOP_BARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:(?:actually|no|wait|oh|ok|okay|jarvis)\W+)+(?:don'?t|do not)\W*$").unwrap());

/// "actually, don't" (cut short): a stop only while something runs or has just run (the caller checks that).
pub fn is_stop_bare(text: &str) -> bool {
    STOP_BARE.is_match(&norm(&clean_transcript(text)))
}

/// True for an interim reading that is clearly the start of a stop ("actually, don't do").
pub fn is_stop_start(text: &str) -> bool {
    STOP_START.is_match(&norm(&clean_transcript(text)))
}

pub fn is_junk(text: &str) -> bool {
    // A bare number or time ("7", "2:30") is an answer, not silence: norm() drops the digits.
    !text.chars().any(|c| c.is_ascii_digit()) && JUNK.contains(&norm(text).replace('\'', "").as_str())
}

/// Strip whisper.cpp annotations such as "[BLANK_AUDIO]", "(music)" and "*sighs*", then tidy spaces.
pub fn clean_transcript(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut depth_close: Option<char> = None;
    for c in raw.chars() {
        match (depth_close, c) {
            (None, '[') => depth_close = Some(']'),
            (None, '(') => depth_close = Some(')'),
            (None, '*') => depth_close = Some('*'),
            (Some(close), c) if c == close => depth_close = None,
            (Some(_), _) => {}
            (None, c) => out.push(c),
        }
    }
    // An unterminated bracket swallowed the rest of the line: treat that as no speech.
    // 1.6.44 gap b: ums and ahs never reach the command or the message.
    fix_app_names(&collapse_repeats(&super::polish::strip_fillers(&out.split_whitespace().collect::<Vec<_>>().join(" "))))
}

/// FIX-CLASS app-name-misheard (7b5c0, 19 Dec 2026; FOUNDER-RULE Joel 19 Dec 2026: "misheard Chrome as crime"): the speech
/// model writes app names as common words (Chrome as crime). Where the word sits like an app name (after open, launch,
/// switch to, in, on; or before browser, window, tab) it is put right. OWNER: voice/phrase.rs fix_app_names
/// TEST: cargo test --lib app_names
pub fn fix_app_names(text: &str) -> String {
    use regex::Regex;
    use std::sync::OnceLock;
    static RULES: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    let rules = RULES.get_or_init(|| {
        let verbs = r"(?i)(?P<pre>\b(?:open|opened|launch|start|run|use|using|switch to|go to|close)\s+(?:the\s+)?)";
        let mk = |words: &str, to: &'static str| (Regex::new(&format!(r"{verbs}(?:{words})\b")).unwrap(), to);
        vec![
            mk("crime|crom|krome|chrom|crumb", "Chrome"),
            mk("ex cell", "Excel"),
            mk("out look", "Outlook"),
            mk("what's app|whats app", "WhatsApp"),
            mk("note pad", "Notepad"),
        ]
    });
    static AFTER: OnceLock<Regex> = OnceLock::new();
    let after = AFTER.get_or_init(|| Regex::new(r"(?i)\b(?:crime|krome)\s+(?P<next>browser|window|windows|tab|tabs)\b").unwrap());
    let mut out = text.to_owned();
    for (re, to) in rules {
        out = re.replace_all(&out, |c: &regex::Captures| format!("{}{}", &c["pre"], to)).into_owned();
    }
    after.replace_all(&out, "Chrome $next").into_owned()
}

/// Jarvis 1.3.0: the small fast model sometimes writes a short sentence twice ("Close three tabs. Close three
/// tabs.", real-voice CI suite B). A sentence repeated straight after itself is said once.
/// 1.6.24 (Suite K3 on 1.6.24 try 1: "Scroll down to the recipe on both tabs. Scroll down to the recipe scroll down
/// to the scroll" started a Claude task, then the final reading stopped it): a cut-short echo that restarts itself
/// several times is still the same echo when every restart is the start of the sentence before it.
/// OWNER: voice/phrase.rs TEST: cargo test --lib echo_that_restarts
fn restarts_of(last: &str, tail: &str) -> bool {
    let k = |w: &str| w.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    let first: Vec<String> = last.split_whitespace().map(k).filter(|w| !w.is_empty()).collect();
    let words: Vec<String> = tail.split_whitespace().map(k).filter(|w| !w.is_empty()).collect();
    let Some(head) = first.first() else { return false };
    if words.len() < 2 || words.first() != Some(head) {
        return false;
    }
    let mut pieces: Vec<Vec<String>> = Vec::new();
    for w in words {
        if &w == head || pieces.is_empty() {
            pieces.push(Vec::new());
        }
        pieces.last_mut().unwrap().push(w);
    }
    pieces.len() >= 2 && pieces.iter().all(|p| p.len() <= first.len() && first[..p.len()] == p[..])
}

/// 1.6.44 (K2 on 1.6.44 artifacts: the pause read was "Draw a rocket with a red body and blue fins. Draw a red", a cut-off echo of
/// the sentence's own first words that is not a prefix of it, so the early task was told garbage and answered "..."): a short unfinished
/// tail of 2 to 4 words that begins with the same first two words as the sentence before it is that echo.
/// OWNER: voice/phrase.rs TEST: cargo test --lib echo_that_restarts
fn restarts_the_lead(last: &str, tail: &str) -> bool {
    let k = |w: &str| w.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    let a: Vec<String> = last.split_whitespace().map(k).filter(|w| !w.is_empty()).collect();
    let b: Vec<String> = tail.split_whitespace().map(k).filter(|w| !w.is_empty()).collect();
    a.len() >= 5 && (2..=4).contains(&b.len()) && a[..2] == b[..2]
}

pub fn collapse_repeats(text: &str) -> String {
    let looped = collapse_loops(text);
    let text = looped.as_str();
    let key = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    // 1.5.1 (Suite K10): "Switch to Chrome. Switch Switch to Chrome." is the same sentence with a stutter.
    let key_once = |s: &str| {
        let mut words: Vec<String> = s.split_whitespace().map(|w| key(w)).filter(|w| !w.is_empty()).collect();
        words.dedup();
        words.concat()
    };
    let mut out: Vec<&str> = Vec::new();
    let mut start = 0;
    let bytes: Vec<(usize, char)> = text.char_indices().collect();
    for (i, (at, c)) in bytes.iter().enumerate() {
        let end = matches!(c, '.' | '?' | '!') && bytes.get(i + 1).is_none_or(|(_, n)| n.is_whitespace());
        if end {
            out.push(text[start..at + c.len_utf8()].trim());
            start = at + c.len_utf8();
        }
    }
    if start < text.len() && !text[start..].trim().is_empty() {
        out.push(text[start..].trim());
    }
    let unfinished = start < text.len() && !text[start..].trim().is_empty();
    let count = out.len();
    let mut kept: Vec<&str> = Vec::new();
    for (i, sentence) in out.into_iter().enumerate() {
        if kept.last().is_some_and(|last| !key(last).is_empty() && (key(last) == key(sentence) || key_once(last) == key_once(sentence))) {
            continue;
        }
        // Jarvis 1.4.0 (CI suite B: "Open Claude Duet. Open Claude"): the fast model starting the same sentence
        // again at the end, unfinished, is the same echo cut short.
        if unfinished
            && i + 1 == count
            && kept.last().is_some_and(|last| {
                // 1.6.23 (Suite K10 on 1.6.22: "close the chrome tab. close close the chrome"): a stutter inside
                // the cut-short echo is still the same echo.
                !key(sentence).is_empty()
                    && (key(last).starts_with(&key(sentence))
                        || key_once(last).starts_with(&key_once(sentence))
                        || restarts_of(last, sentence)
                        || restarts_the_lead(last, sentence))
            })
        {
            continue;
        }
        kept.push(sentence);
    }
    kept.join(" ")
}

/// Jarvis 1.5.1 (Suite K10, K4): whisper sometimes loops a phrase with no full stop between the copies ("Open
/// Chrome Open Chrome Open Chrome ..." for one "Open Chrome."). A run of two to eight words repeated straight after
/// itself is kept once. Single repeated words ("Go go go") stay as said.
fn collapse_loops(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let k = |w: &str| w.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    let keys: Vec<String> = words.iter().map(|w| k(w)).collect();
    let mut keep: Vec<usize> = Vec::with_capacity(words.len());
    let mut i = 0;
    while i < words.len() {
        let mut skipped = false;
        for n in (2..=8).rev() {
            if keep.len() >= n && i + n <= words.len() {
                let prev: Vec<&String> = keep[keep.len() - n..].iter().map(|&j| &keys[j]).collect();
                if prev.iter().all(|p| !p.is_empty()) && prev.iter().zip(&keys[i..i + n]).all(|(a, b)| *a == b) {
                    i += n;
                    skipped = true;
                    break;
                }
            }
        }
        if !skipped {
            keep.push(i);
            i += 1;
        }
    }
    // A loop cut off at the end ("... Open Chrome Open C") goes too when it starts the phrase just kept.
    keep.iter().map(|&j| words[j]).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod loop_tests {
    use super::collapse_repeats;
    #[test]
    fn a_looping_phrase_is_kept_once() {
        assert_eq!(collapse_repeats("Open Chrome Open Chrome Open Chrome Open Chrome Open Chrome"), "Open Chrome");
        assert_eq!(collapse_repeats("Switch to Chrome. Switch Switch to Chrome."), "Switch to Chrome.");
        assert_eq!(collapse_repeats("Open Instagram, actually no. Open Instagram, open Instagram, open Instagram,"), "Open Instagram, actually no.");
        // planted: real speech stays
        assert_eq!(collapse_repeats("Go go go to Mr. Beast on Instagram."), "Go go go to Mr. Beast on Instagram.");
        assert_eq!(collapse_repeats("Find a chocolate cake recipe and a cookie recipe."), "Find a chocolate cake recipe and a cookie recipe.");
        assert_eq!(collapse_repeats("Close tab, close tab"), "Close tab,");
    }
}

#[cfg(test)]
mod repeat_tests {
    use super::collapse_repeats;
    #[test]
    fn a_sentence_said_twice_in_a_row_is_kept_once() {
        assert_eq!(collapse_repeats("Close three tabs. Close three tabs."), "Close three tabs.");
        // 1.6.44: a cut-off echo of the sentence's own first words
        assert_eq!(collapse_repeats("Draw a rocket with a red body and blue fins. Draw a red"), "Draw a rocket with a red body and blue fins.");
        assert_eq!(collapse_repeats("Draw a rocket with a red body. Draw a blue sky behind it"), "Draw a rocket with a red body. Draw a blue sky behind it");
        assert_eq!(collapse_repeats("Dismiss Jarvis. Dismiss Jarvis."), "Dismiss Jarvis.");
        // planted: different sentences, and a word repeated inside one, stay as said
        assert_eq!(collapse_repeats("Open it. Close it."), "Open it. Close it.");
        assert_eq!(collapse_repeats("Go go go to Mr. Beast on Instagram."), "Go go go to Mr. Beast on Instagram.");
        assert_eq!(collapse_repeats("What time is it"), "What time is it");
        // 1.4.0: the echo cut short at the end goes too; a different unfinished sentence stays
        assert_eq!(collapse_repeats("Open Claude Duet. Open Claude"), "Open Claude Duet.");
        assert_eq!(collapse_repeats("Open Claude Duet. Then message"), "Open Claude Duet. Then message");
        // 1.6.23 (K10 on 1.6.22): a stuttered cut-short echo goes; a new unfinished sentence after it stays
        assert_eq!(collapse_repeats("close the chrome tab. close close the chrome"), "close the chrome tab.");
        assert_eq!(collapse_repeats("Close the Chrome tab. Close the other one"), "Close the Chrome tab. Close the other one");
    }
}

/// What an utterance means to the session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Utterance {
    Nothing,
    /// "dismiss Jarvis" or "you are dismissed": stop listening.
    Dismiss,
    Stop,
    /// 1.5.1 (Suite K6): "pause": hold the running task, keep it.
    Pause,
    /// 1.5.1 (Suite K6): "resume", "carry on": continue the held task.
    Resume,
    /// 1.6.19: "do that again": rerun the last task as it was.
    Again,
    Command(String),
}

pub fn classify(text: &str) -> Utterance {
    let cleaned = clean_transcript(text);
    if is_junk(&cleaned) {
        Utterance::Nothing
    } else if is_dismiss(&cleaned) {
        Utterance::Dismiss
    } else if is_stop(&cleaned) {
        Utterance::Stop
    } else if PAUSE.is_match(&norm(&cleaned)) {
        Utterance::Pause
    } else if RESUME.is_match(&norm(&cleaned)) {
        Utterance::Resume
    } else if AGAIN.is_match(&norm(&cleaned)) {
        Utterance::Again
    } else {
        Utterance::Command(cleaned)
    }
}


/// Item 4: first words that make a sentence an instruction or a question to an assistant. Anything else
/// ("she said they would come", "yeah so I told him") is people talking to each other.
const STARTERS: &[&str] = &[
    "open", "close", "launch", "start", "run", "go", "switch", "show", "tell", "find", "search", "look", "click",
    "type", "write", "send", "reply", "read", "play", "pause", "stop", "scroll", "copy", "paste", "undo", "redo",
    "save", "delete", "remove", "create", "make", "add", "put", "set", "turn", "move", "drag", "select", "take",
    "check", "get", "give", "bring", "pull", "pick", "use", "try", "fill", "submit", "book", "buy", "order",
    "email", "message", "call", "text", "post", "share", "download", "upload", "install", "update", "change",
    "rename", "edit", "print", "zoom", "refresh", "reload", "minimise", "minimize", "maximise", "maximize", "mute",
    "unmute", "resume", "continue", "cancel", "next", "previous", "back", "again", "repeat", "also", "not", "no",
    "instead", "actually", "wait", "but", "what", "what's", "whats", "when", "where", "who", "who's", "why", "how",
    "which", "can", "could", "would", "will", "is", "are", "do", "does", "did", "should", "please", "remind",
    "help", "let", "let's", "lets", "list", "sort", "filter", "summarise", "summarize", "translate", "explain",
    "compare", "calculate", "keep", "hold", "double", "right", "left", "press", "hit", "enter", "navigate", "visit",
    "log", "sign", "schedule", "cancel", "ask", "answer", "draft", "dismiss", "jarvis", "snooze", "pick", "where",
];

/// 1.6.49 (voice battery 102: a TV news line was carried out as an order). Narrow on purpose, because the default is
/// that what he says is for Jarvis (Joel 18 Dec): only a report about other people, opening like a bulletin, with a
/// reporting word and no I, you, we or please.
/// OWNER: voice/phrase.rs TEST: cargo test --lib broadcast_
fn broadcast_talk(words: &[String]) -> bool {
    const OPENS: &[&str] = &["police", "in", "officials", "residents", "authorities", "meanwhile", "the"];
    const REPORTS: &[&str] = &["say", "says", "said", "will", "won", "announced", "reported"];
    const PERSONAL: &[&str] = &["i", "i'm", "i'd", "i'll", "me", "my", "you", "your", "we", "our", "us", "please"];
    words.len() >= 4
        && OPENS.contains(&words[0].as_str())
        && words.iter().any(|w| REPORTS.contains(&w.as_str()))
        && !words.iter().any(|w| PERSONAL.contains(&w.as_str()))
}

/// Words people use to start a sentence that carry no meaning of their own.
const LEAD_FILLER: &[&str] = &["hey", "ok", "okay", "so", "well", "um", "uh", "and", "then", "now", "just", "oh", "alright"];

// Jarvis 1.5.1: "javi's"/"javis" is how tiny.en hears an Australian "Jarvis" (au-clips eval 19 Dec 2026).
pub const NAME_VARIANTS: &[&str] = &["jarvis", "jervis", "travis", "charvis", "jarvas", "jarvus", "javi's", "javis", "jarvi's", "javas", "jarvey", "jarvice"];

/// 1.6.46: words that cut Jarvis off the moment they are read, while it is speaking: a stop, or its name first.
pub fn cuts_in(text: &str) -> bool {
    let t = norm(text);
    let first = t.split(' ').next().unwrap_or("");
    // "actually, don't" cuts in too, so the change of mind is not held back until a second reading.
    matches!(classify(text), Utterance::Stop | Utterance::Pause | Utterance::Dismiss) || is_stop_start(text) || is_stop_bare(text) || NAME_VARIANTS.contains(&first) || matches!(first, "stop" | "wait" | "no" | "cancel" | "quiet")
}

/// What words heard while Jarvis is speaking do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverVoice {
    /// Stop the voice and act on the words.
    Stop,
    /// An early reading not sure enough yet: ignore it.
    Wait,
    /// Leave the voice playing but still take the reading (it ends "Hearing you").
    Pass,
}

/// `finished`: the accurate read of a whole sentence. `unsure`: a finished read the recogniser doubts. `times`: how many
/// readings of this sentence have been heard over the voice. A cough or a door (an empty or junk read) never stops it.
pub fn over_voice(words: &str, finished: bool, unsure: bool, times: u32) -> OverVoice {
    if !finished && !cuts_in(words) && (times < 2 || words.split_whitespace().count() < 3) {
        return if unsure { OverVoice::Pass } else { OverVoice::Wait };
    }
    if classify(words) == Utterance::Nothing { OverVoice::Pass } else { OverVoice::Stop }
}

/// 1.6.44 (K23: "Javas, what are my reminders?" went to Claude because only the exact word "Jarvis" was cut off the front): the
/// sentence without the leading name (and "hey", "ok"), however the speech model spelt it, with the stop after it ("Jarvis.", "Jarvis,") gone.
/// OWNER: voice/phrase.rs TEST: cargo test --lib name_variants_
pub fn strip_name(text: &str) -> String {
    let mut rest = text.trim();
    loop {
        let word_end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
        let word = rest[..word_end].trim_matches(|c: char| !c.is_alphanumeric() && c != '\'').to_lowercase().replace('\u{2019}', "'");
        if !word.is_empty() && (NAME_VARIANTS.contains(&word.as_str()) || matches!(word.as_str(), "hey" | "ok" | "okay")) && word_end < rest.len() {
            rest = rest[word_end..].trim_start();
        } else {
            break;
        }
    }
    rest.to_string()
}

/// 1.6.21 (Joel 20 Dec 2026, idea 6): while asleep, speech that STARTS with the name ("Jarvis", "hey Jarvis",
/// "ok Jarvis, open Chrome") wakes Jarvis. Returns the words after the name (empty = just wake and listen).
/// The name mid-sentence ("I was talking to Jarvis") never wakes it.
pub fn wake_call(text: &str) -> Option<String> {
    let cleaned = clean_transcript(text);
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    let key = |w: &str| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'').to_lowercase();
    let mut at = 0;
    while at < words.len() && matches!(key(words[at]).as_str(), "hey" | "ok" | "okay" | "hi" | "yo" | "oi") {
        at += 1;
    }
    let name = key(words.get(at)?);
    if !NAME_VARIANTS.contains(&name.as_str()) {
        return None;
    }
    let rest = words[at + 1..].join(" ");
    Some(rest.trim_matches(|c: char| c == ',' || c == '.' || c.is_whitespace()).to_string())
}

/// Is this speech meant for the assistant? A local, free check run before Claude. It is deliberately
/// generous: it only says no to plain talk between people (a statement about someone else, a one or two
/// word reaction). The caller never applies it to the first seconds after the box opens, to a Stop,
/// to an instant command, or to anything that says the name.
pub fn addressed(text: &str) -> bool {
    let words: Vec<String> = norm(text).split(' ').filter(|w| !w.is_empty()).map(str::to_owned).collect();
    if words.is_empty() {
        // Only a number or a time: an answer.
        return text.chars().any(|c| c.is_ascii_digit());
    }
    if words.iter().any(|w| NAME_VARIANTS.contains(&w.as_str())) {
        return true;
    }
    let mut at = 0;
    while at < words.len() - 1 && LEAD_FILLER.contains(&words[at].as_str()) {
        at += 1;
    }
    // 1.6.44 idea 38: a correction ("that's wrong, it's Bondi") is always for Jarvis.
    if crate::correct::read(text).is_some() {
        return true;
    }
    let first = words[at].as_str();
    let second = words.get(at + 1).map(String::as_str).unwrap_or("");
    if STARTERS.contains(&first) {
        // "right" and "no" alone are replies to a person, not instructions.
        return !(words.len() - at <= 1 && matches!(first, "right" | "no" | "not" | "wait" | "but" | "again"));
    }
    if broadcast_talk(&words) {
        return false;
    }
    // Plain retelling of a conversation with someone else ("yes so I was telling her ...") is still not for Jarvis.
    let joined = format!(" {} ", words.join(" "));
    if [" was telling ", " i told her ", " i told him ", " she said ", " he said ", " they said ", " told me that "]
        .iter()
        .any(|p| joined.contains(p))
    {
        return false;
    }
    // Joel 18 Dec 2026 8:42pm: "Sometimes it would say that one of the things I said was ignored as it wasn't for it,
    // even though it was." Default is now YES: only plain talk about other people or a bare reaction is left out.
    match first {
        "i" | "id" | "i'd" | "i'll" | "i'm" | "we" | "we'd" => {
            !matches!(second, "was" | "told" | "think" | "thought" | "mean" | "guess" | "know" | "just" | "had" | "saw")
        }
        "he" | "she" | "they" | "he's" | "she's" | "they're" | "his" | "her" | "their" | "that" | "that's" | "was"
        | "yeah" | "yep" | "yup" | "nah" | "haha" | "lol" | "hmm" | "mm" | "mhm" | "bye" => false,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn broadcast_lines_are_left_alone_and_orders_are_not() {
        for tv in ["Police say the road will stay closed until this evening.", "In sport, the home side won by twelve points after a late charge."] {
            assert!(!super::addressed(tv), "{tv}");
        }
        for order in ["The weather in Bondi tomorrow", "In the folder that's open, rename every file", "The invoice from Sam, find it", "Will it rain today?", "Jarvis, the news said it will rain, check that"] {
            assert!(super::addressed(order), "{order}");
        }
    }

    #[test]
    fn name_variants_are_cut_off_the_front() {
        use super::strip_name as f;
        assert_eq!(f("Javas, what are my reminders?"), "what are my reminders?");
        assert_eq!(f("Jarvis. What are my reminders?"), "What are my reminders?");
        assert_eq!(f("Hey Jarvis, cancel the reminder."), "cancel the reminder.");
        assert_eq!(f("Jarvis"), "Jarvis");
        assert_eq!(f("open Chrome"), "open Chrome");
        assert_eq!(f("Javi's, remind me in two minutes to call Jon"), "remind me in two minutes to call Jon");
    }

    #[test]
    fn app_names_misheard_as_common_words_are_put_right() {
        use super::fix_app_names as f;
        assert_eq!(f("Open crime and go to instagram.com/mrbeast"), "Open Chrome and go to instagram.com/mrbeast");
        assert_eq!(f("open the crime browser"), "open the Chrome browser");
        assert_eq!(f("Switch to ex cell, then open out look."), "Switch to Excel, then open Outlook.");
        // Planted: a real sentence about crime is left alone.
        assert_eq!(f("Search for crime statistics in Sydney"), "Search for crime statistics in Sydney");
        assert_eq!(f("Open Chrome"), "Open Chrome");
        assert_eq!(f("Write a note about crime and punishment"), "Write a note about crime and punishment");
    }

    use super::*;

    #[test]
    fn stop_bare_reading() {
        for line in ["Actually, don't", "No, don't.", "wait, do not", "Jarvis, actually don't"] {
            assert!(is_stop_bare(line), "{line}");
        }
        for line in ["don't", "actually, don't open", "Actually.", "open YouTube"] {
            assert!(!is_stop_bare(line), "{line}");
        }
    }

    #[test]
    fn echo_that_restarts_is_dropped() {
        assert_eq!(
            collapse_repeats("Scroll down to the recipe on both tabs. Scroll down to the recipe scroll down to the scroll"),
            "Scroll down to the recipe on both tabs."
        );
        // a real second command that happens to start the same way is kept
        assert_eq!(collapse_repeats("Open YouTube. Open Gmail"), "Open YouTube. Open Gmail");
    }

    #[test]
    fn dismiss_phrases() {
        for yes in [
            "dismiss Jarvis",
            "Dismiss, Jarvis.",
            "okay dismiss jarvis please",
            "Dismissed Jarvis",
            "dismiss Jervis",
            "dismiss Travis",
            "You are dismissed",
            "you're dismissed.",
            "You\u{2019}re dismissed",
            "your dismissed",
        ] {
            assert!(is_dismiss(yes), "{yes:?} should dismiss");
        }
        for no in [
            "dismiss the notification",
            "I dismissed it",
            "open Jarvis",
            "dismiss",
            "jarvis",
            "you are done",
            "",
        ] {
            assert!(!is_dismiss(no), "{no:?} must not dismiss");
        }
    }

    #[test]
    fn stop_words_are_bare_only() {
        assert!(is_stop("Stop."));
        assert!(is_stop("cancel"));
        assert!(is_stop("stop it!"));
        assert!(!is_stop("stop the music"));
        assert!(!is_stop("don't stop"));
    }

    #[test]
    fn junk_outputs_are_dropped() {
        assert!(is_junk(""));
        assert!(is_junk("Thank you."));
        assert!(is_junk("  Okay. "));
        assert!(!is_junk("open claude"));
    }

    #[test]
    fn annotations_are_stripped() {
        assert_eq!(clean_transcript("[BLANK_AUDIO]"), "");
        assert_eq!(clean_transcript(" Open  Claude (music) now"), "Open Claude now");
        assert_eq!(clean_transcript("*sighs* close tab"), "close tab");
        assert_eq!(clean_transcript("close [unfinished"), "close");
    }

    #[test]
    fn stop_start_reading() {
        for line in ["Actually, don't do", "actually dont do", "No, don't do that", "Wait, do not do", "actually don't do it"] {
            assert!(is_stop_start(line), "{line}");
        }
        for line in ["don't do", "don't do that again tomorrow", "actually open YouTube", "no, don't open", "actually, don't"] {
            assert!(!is_stop_start(line), "{line}");
        }
    }

    #[test]
    fn a_number_alone_is_an_answer_not_silence() {
        for t in ["7.", "2:30", "20", "250."] {
            assert!(!is_junk(t), "{t}");
            assert!(addressed(t), "{t}");
            assert!(matches!(classify(t), Utterance::Command(_)), "{t}");
        }
        assert!(is_junk("...") && !addressed("..."));
    }

    #[test]
    fn noise_never_stops_the_voice_and_words_still_do() {
        for t in ["", "you", "Thank you.", "(coughs)"] {
            assert_eq!(over_voice(t, true, false, 1), OverVoice::Pass, "{t}");
            assert_ne!(over_voice(t, false, true, 1), OverVoice::Stop, "{t}");
            assert_ne!(over_voice(t, false, false, 3), OverVoice::Stop, "{t}");
        }
        assert_eq!(over_voice("open my email", false, true, 1), OverVoice::Pass, "one doubtful read");
        assert_eq!(over_voice("open my email", false, false, 1), OverVoice::Wait);
        assert_eq!(over_voice("open my email", false, false, 2), OverVoice::Stop);
        assert_eq!(over_voice("open my email", true, false, 1), OverVoice::Stop);
        assert_eq!(over_voice("stop", false, true, 1), OverVoice::Stop);
    }

    #[test]
    fn a_change_of_mind_cuts_into_jarvis_speaking() {
        for t in ["actually, don't", "Actually, don't do", "actually dont do that"] {
            assert!(cuts_in(t), "{t}");
        }
        assert!(!cuts_in("actually the other one") && !cuts_in("you"));
    }

    #[test]
    fn classify_covers_each_case() {
        assert_eq!(classify("[BLANK_AUDIO]"), Utterance::Nothing);
        assert_eq!(classify("Thank you."), Utterance::Nothing);
        assert_eq!(classify("Dismiss Jarvis."), Utterance::Dismiss);
        assert_eq!(classify("(clears throat) you are dismissed"), Utterance::Dismiss);
        assert_eq!(classify("Stop"), Utterance::Stop);
        assert_eq!(classify(" Open Claude Duet. "), Utterance::Command("Open Claude Duet.".into()));
    }

    #[test]
    fn plain_talk_between_people_is_not_addressed_to_jarvis() {
        for chatter in [
            "Yeah so I told her the meeting moved to Thursday afternoon.",
            "She said she is coming over tomorrow.",
            "And then he just left.",
            "Right.",
            "That was a really good game last night.",
            "Yes so I was telling her",
        ] {
            assert!(!addressed(chatter), "{chatter}");
        }
    }

    #[test]
    fn instructions_questions_and_the_name_are_addressed() {
        for line in [
            "Open the calendar and add lunch with Sam.",
            "What time is it?",
            "Can you find the cheapest flight to Melbourne",
            "Hey Jarvis, she said she is coming",
            "I want you to open Discord",
            "Also make it bold",
            "Please close this window",
            // Joel 18 Dec 2026: things he said to it that were wrongly ignored
            "MrBeast on Instagram",
            "Myself",
            "WhatsApp please",
            "The one at the top",
            "Message to myself saying hi",
            "Instagram now",
            "I said open WhatsApp",
        ] {
            assert!(addressed(line), "{line}");
        }
    }

    #[test]
    fn australian_mishearings_of_the_name_still_count() {
        // Jarvis 1.5.1 item 9: tiny.en hears an Australian "Jarvis" as "Javi's" (au-clips eval 19 Dec 2026).
        assert!(addressed("Javi's, scroll down"));
        assert!(addressed("javis what time is it"));
        assert!(is_dismiss("dismiss Javi's"));
        assert!(is_dismiss("Dismiss Jarvis"));
    }

    #[test]
    fn changing_your_mind_stops_at_once() {
        for line in ["Actually, don't do that.", "actually dont do that", "No, don't do that", "Never mind.", "forget it", "Stop.", "wait, cancel that"] {
            assert!(is_stop(line), "{line}");
        }
        for line in ["undo that", "don't do that again tomorrow, open YouTube", "open YouTube", "stop the music on Spotify"] {
            assert!(!is_stop(line), "{line}");
        }
    }

    #[test]
    fn spoken_pause_and_resume_are_instant() {
        for l in ["Pause.", "pause please", "Jarvis, hold on."] { assert_eq!(classify(l), Utterance::Pause, "{l}"); }
        for l in ["Resume.", "carry on", "Keep going, Jarvis."] { assert_eq!(classify(l), Utterance::Resume, "{l}"); }
        for l in ["pause the video", "continue the email to Alan", "resume my playlist"] {
            assert!(matches!(classify(l), Utterance::Command(_)), "{l}");
        }
    }

    #[test]
    fn do_that_again_is_its_own_utterance() {
        for line in ["Do that again.", "Jarvis, do it again please", "again", "repeat that", "one more time", "same again"] {
            assert_eq!(classify(line), Utterance::Again, "{line}");
        }
        assert!(matches!(classify("open chrome again"), Utterance::Command(_)));
        assert!(matches!(classify("do that again but in red"), Utterance::Command(_)));
    }

    #[test]
    fn wake_word_only_at_the_start() {
        assert_eq!(wake_call("Jarvis."), Some(String::new()));
        assert_eq!(wake_call("Hey Jarvis, open Chrome."), Some("open Chrome".into()));
        assert_eq!(wake_call("ok javis open spotify"), Some("open spotify".into()));
        assert_eq!(wake_call("I was telling Jarvis about it"), None);
        assert_eq!(wake_call("what's for dinner"), None);
    }

    #[test]
    fn unheard_reply_is_held_but_real_answers_are_not() {
        for r in ["Sorry sir, I only caught part of that. What would you like to know?",
            "Sorry, sir, I didn't catch that. What should I change on the drawing?", "…", "Could you repeat that?"] {
            assert!(super::unheard_reply(r), "{r}");
        }
        for r in ["Cloud removed, sir.", "Yes, about 21 degrees at 7am in Bondi: warm enough for the beach.",
            "Here is the dragon.", "Draw what?", "Done."] {
            assert!(!super::unheard_reply(r), "{r}");
        }
    }
}
