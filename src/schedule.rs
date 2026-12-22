//! 1.6.21 (Joel 20 Dec 2026, ideas 12, 14, 24).
//! 12, timed tasks: "at 3pm open my email and ...", "in 10 minutes ...", "tomorrow at 9am ...": at that time Jarvis
//!     wakes up by itself and does the task (Joel: "without me having to enable it or start it up").
//! 14, spoken reminders: "remind me in 20 minutes to call Jon" says the reminder at that time, even asleep.
//! 24, routines: "remember this as morning" saves the tasks done since Jarvis last woke; "morning" (or "run
//!     morning") runs them all, in order.
//! Read on the laptop with no Claude call, so setting one is instant. Kept in ~/.config/jarvis/ so a restart
//! (or Windows login, Jarvis starts asleep) keeps them.

use std::{
    collections::BTreeMap,
    sync::{LazyLock, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timed {
    /// Unix seconds when it is due.
    pub at: u64,
    pub task: String,
    /// true: only say it ("Reminder: ..."); false: do it as a task.
    pub remind: bool,
    /// 1.6.44 (Joel 21 Dec 2026, idea 39): 0 = once; otherwise it comes round again this many seconds after it fires
    /// ("remind me every day at 9am to ..." is 86400). Old schedule.json files have no such field: they read as once.
    #[serde(default)]
    pub repeat_secs: u64,
    /// The time of day asked for (seconds since local midnight) when it was said as a clock time, so it stays on the
    /// clock across a daylight saving change. None for "in 10 minutes" and older files.
    #[serde(default)]
    pub clock: Option<u32>,
}

impl Timed {
    /// A one-off item.
    pub fn once(at: u64, task: String, remind: bool) -> Self {
        Self { at, task, remind, repeat_secs: 0, clock: None }
    }

    /// Remember the clock time it was asked for: `delay` seconds after `now_of_day`.
    pub fn kept_to_clock(mut self, by_clock: bool, delay: u64, now_of_day: u64) -> Self {
        self.clock = by_clock.then(|| ((now_of_day + delay) % 86_400) as u32);
        self
    }
}

/// What a sentence asks for, read locally.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// `by_clock`: said as a time of day ("at 3pm"), not as a wait ("in 10 minutes").
    Later { delay_secs: u64, task: String, remind: bool, when: String, by_clock: bool },
    SaveRoutine(String),
    RunRoutine(String),
    /// 1.6.44 idea 39: "remind me every day at 9am to ...", "every 2 hours remind me to ...".
    Every { first_delay: u64, repeat_secs: u64, task: String, when: String },
    /// "what are my reminders".
    ListReminders,
    /// "cancel the reminder", "cancel my reminder about X" (None = the one that just fired, else the next due).
    CancelReminder(Option<String>),
    /// "cancel all my reminders".
    CancelAllReminders,
    /// "snooze" (adds `secs` to the reminder that just fired; 10 minutes unless said).
    Snooze(u64),
}

static IN_REL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:in|after)\s+(an?|one|\d+|a couple of|two|three|five|ten|fifteen|twenty|thirty|forty five|half an)\s*(seconds?|secs?|minutes?|mins?|hours?|hrs?)\b[,]?\s*(?:to\s+|and\s+)?(.*)$").unwrap()
});
static AT_ABS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(tomorrow\s+)?(?:at\s+)(\d{1,2})(?:[:.](\d{2}))?\s*(am|pm|a\.m\.|p\.m\.)?(\s+tomorrow)?\b[,]?\s*(?:to\s+|and\s+)?(.*)$").unwrap()
});
static REMIND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:please\s+)?remind me\s+(.*)$").unwrap());
static TRAIL_REL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(.*?)\s+((?:in|after)\s+(?:an?|one|\d+|a couple of|two|three|five|ten|fifteen|twenty|thirty|forty five|half an)\s*(?:seconds?|secs?|minutes?|mins?|hours?|hrs?)|(?:tomorrow\s+)?at\s+\d{1,2}(?:[:.]\d{2})?\s*(?:am|pm|a\.m\.|p\.m\.)?(?:\s+tomorrow)?)\W*$").unwrap()
});
static SAVE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:remember|save)\s+(?:this|that|these|those)(?:\s+tasks?)?\s+as\s+(?:my\s+|a\s+|the\s+)?([a-z][a-z ]{0,30}?)(?:\s+routine)?\W*$").unwrap()
});
static RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:run|do|start)\s+(?:my\s+|the\s+)?([a-z][a-z ]{0,30}?)(?:\s+routine)?\W*$").unwrap());

fn number(word: &str) -> Option<u64> {
    Some(match word.to_ascii_lowercase().as_str() {
        "a" | "an" | "one" => 1,
        "a couple of" | "two" => 2,
        "three" => 3,
        "five" => 5,
        "ten" => 10,
        "fifteen" => 15,
        "twenty" => 20,
        "thirty" => 30,
        "forty five" => 45,
        "half an" => return Some(0),
        n => n.parse().ok()?,
    })
}

fn rel_secs(count: &str, unit: &str) -> Option<u64> {
    let unit = unit.to_ascii_lowercase();
    if count.eq_ignore_ascii_case("half an") {
        return unit.starts_with('h').then_some(1800);
    }
    let n = number(count)?;
    Some(if unit.starts_with('s') { n } else if unit.starts_with('m') { n * 60 } else { n * 3600 })
}

/// Seconds from now until a clock time, given the local time of day now (seconds since local midnight).
fn until(hour: u32, minute: u32, ampm: Option<&str>, tomorrow: bool, now_of_day: u64) -> Option<u64> {
    if hour > 23 || minute > 59 {
        return None;
    }
    let mut h = hour;
    match ampm.map(|s| s.to_ascii_lowercase().replace('.', "")) {
        Some(ref p) if p == "pm" && h < 12 => h += 12,
        Some(ref p) if p == "am" && h == 12 => h = 0,
        None if h < 7 => h += 12, // "at 3" means 3pm in a working day
        _ => {}
    }
    let target = u64::from(h) * 3600 + u64::from(minute) * 60;
    let mut delay = if target > now_of_day { target - now_of_day } else { target + 86_400 - now_of_day };
    if tomorrow && delay < 86_400 && target > now_of_day {
        delay += 86_400;
    }
    Some(delay)
}

fn when_words(delay: u64) -> String {
    if delay < 120 {
        format!("in {delay} seconds")
    } else if delay < 3 * 3600 {
        format!("in {} minutes", delay.div_ceil(60))
    } else {
        format!("in about {} hours", (delay + 1800) / 3600)
    }
}

// ---------------------------------------------------------------- 1.6.44 idea 39: complete reminders

/// 1.6.44 (Joel 21 Dec 2026, idea 39 "make reminders complete"): "what are my reminders" lists them aloud, "cancel the
/// reminder" / "cancel my reminder about X" removes one, "snooze" pushes the one that just fired back 10 minutes, and
/// "remind me every day at 9am to ..." comes round again after it fires. All read on the laptop, no Claude turn.
/// OWNER: schedule.rs TEST: cargo test --lib reminders_
static LIST_ASK: LazyLock<Regex> = LazyLock::new(|| {
    // Only the person's own list: "reminders" follows the asking words directly, and nothing about something else follows it
    // ("check my email for the payment reminder" is a task).
    Regex::new(r"(?i)^(?:(?:please|ok|okay|hey|jarvis)\W+)*(?:what(?:'s|s| is| are)?|which|list(?: out)?|read(?: out)?(?: me)?|show(?: me)?|tell me|check|do i have|have i got|are there|any|how many)(?:\s+(?:all|of|are|is|what))*(?:\s+(?:my|the|any|those|these))?(?:\s+(?:current|upcoming|next|pending))?\s+reminder(?:'?s)?(?:\s+(?:do i have|have i got|i have|i've got|are there|is there|are set|are|have i set|are coming up|coming up|set|(?:for )?today|(?:for )?tomorrow|left|now|please|jarvis))*\W*$").unwrap()
});
static CANCEL_ASK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:(?:please|ok|okay|hey|jarvis)\W+)*(?:cancel|delete|remove|clear|forget|scrap)\s+(?:(?:all|every)\s+)?(?:of\s+)?(?:my\s+|the\s+|that\s+|this\s+|those\s+|these\s+)?(?P<all>(?:all|every)\s+)?(?:(?:last|next|current|latest)\s+)?reminders?(?:\s+(?:about|to|for|on|of)\s+(?P<topic>.+?))?(?:\s+please)?\W*$").unwrap()
});
static CANCEL_ALL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:(?:please|ok|okay|hey|jarvis)\W+)*(?:cancel|delete|remove|clear)\s+(?:all|every)\s+(?:of\s+)?(?:my\s+|the\s+)?reminders?\W*$|^(?:(?:please|ok|okay|hey|jarvis)\W+)*(?:cancel|delete|remove|clear)\s+(?:all\s+)?(?:of\s+)?(?:my|the)\s+reminders\W*$").unwrap()
});
static SNOOZE_ASK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:(?:please|ok|okay|hey|jarvis)\W+)*(?:snooze(?:\s+(?:it|that|this|the reminder|my reminder))?|remind me again|ask me again)(?:\s+(?:in|for)\s+(?P<n>an?|one|two|three|five|ten|fifteen|twenty|thirty|\d+)\s*(?P<u>minutes?|mins?|hours?|hrs?))?(?:\s+please)?\W*$").unwrap()
});
static EVERY_DAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:(?:every|each)\s+(?P<part>day|morning|afternoon|evening|night)|(?P<daily>daily))(?:\s+at\s+(?P<h>\d{1,2})(?:[:.](?P<m>\d{2}))?\s*(?P<ap>am|pm|a\.m\.|p\.m\.)?)?").unwrap()
});
static EVERY_N: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bevery\s+(?P<n>\d+|an?|one|two|three|five|ten|fifteen|twenty|thirty|half an?)?\s*(?P<u>hours?|hrs?|minutes?|mins?)\b").unwrap()
});

/// Shortest gap a repeating reminder may have (a typo like "every second" never floods the person).
const MIN_REPEAT_SECS: u64 = 300;

/// How long after a reminder fires "snooze" and "cancel the reminder" still mean that one.
const FIRED_WINDOW_SECS: u64 = 30 * 60;

/// "every day at 9am", "daily", "every morning", "every 2 hours": the part of a reminder sentence about repeating.
fn repeat_clause(rest: &str, now_of_day: u64) -> Option<Ask> {
    if let Some(c) = EVERY_DAY.captures(rest) {
        let whole = c.get(0)?;
        let (default_h, word) = match c.name("part").map(|m| m.as_str().to_ascii_lowercase()).as_deref() {
            Some("morning") => (9, "morning"),
            Some("afternoon") => (14, "afternoon"),
            Some("evening") => (18, "evening"),
            Some("night") => (21, "night"),
            _ => (9, "day"),
        };
        let (h, m, ap) = match c.name("h") {
            Some(h) => (h.as_str().parse().ok()?, c.name("m").map_or(Some(0), |m| m.as_str().parse().ok())?, c.name("ap").map(|a| a.as_str())),
            // No clock said: the part of the day gives a sensible one, already 24-hour.
            None => (default_h, 0, Some("24h")),
        };
        let (h24, minute) = resolve_clock(h, m, ap)?;
        let first_delay = until(h24, minute, Some("24h"), false, now_of_day)?;
        let before = rest[..whole.start()].trim();
        let after = rest[whole.end()..].trim();
        let task = format!("{before} {after}").trim().trim_start_matches("to ").trim_start_matches("that ").trim().trim_end_matches(" to").trim().to_string();
        if task.is_empty() {
            return None;
        }
        return Some(Ask::Every {
            first_delay,
            repeat_secs: 86_400,
            task,
            when: format!("every {word} at {}", clock_words(u64::from(h24) * 3600 + u64::from(minute) * 60)),
        });
    }
    let c = EVERY_N.captures(rest)?;
    let whole = c.get(0)?;
    let count = match c.name("n").map(|m| m.as_str().to_ascii_lowercase()) {
        None => 1,
        Some(n) if n.starts_with("half") => 0,
        Some(n) => number(&n)?,
    };
    let unit = c.name("u")?.as_str().to_ascii_lowercase();
    let secs = if count == 0 {
        unit.starts_with('h').then_some(1800)?
    } else if unit.starts_with('h') {
        count * 3600
    } else {
        count * 60
    };
    if secs < MIN_REPEAT_SECS {
        return None;
    }
    let before = rest[..whole.start()].trim();
    let after = rest[whole.end()..].trim();
    let task = format!("{before} {after}").trim().trim_start_matches("to ").trim_start_matches("that ").trim().to_string();
    if task.is_empty() {
        return None;
    }
    let when = if secs == 1800 {
        "every half hour".to_string()
    } else if secs % 3600 == 0 {
        if secs == 3600 { "every hour".to_string() } else { format!("every {} hours", secs / 3600) }
    } else {
        format!("every {} minutes", secs / 60)
    };
    Some(Ask::Every { first_delay: secs, repeat_secs: secs, task, when })
}

/// (hour, minute, am/pm word or "24h" for an hour that is already 24-hour) -> 24-hour clock.
fn resolve_clock(hour: u32, minute: u32, ampm: Option<&str>) -> Option<(u32, u32)> {
    if hour > 23 || minute > 59 {
        return None;
    }
    let mut h = hour;
    match ampm.map(|s| s.to_ascii_lowercase().replace('.', "")) {
        Some(ref p) if p == "24h" => {}
        Some(ref p) if p == "pm" && h < 12 => h += 12,
        Some(ref p) if p == "am" && h == 12 => h = 0,
        None if h < 7 => h += 12, // "at 3" means 3pm in a working day
        _ => {}
    }
    Some((h, minute))
}

/// "9am", "3:30pm", "noon" style words for a time of day (seconds since midnight). Spoken, so no dashes.
pub fn clock_words(secs_of_day: u64) -> String {
    let h24 = (secs_of_day / 3600) % 24;
    let m = (secs_of_day % 3600) / 60;
    let (h12, ap) = match h24 {
        0 => (12, "am"),
        1..=11 => (h24, "am"),
        12 => (12, "pm"),
        _ => (h24 - 12, "pm"),
    };
    if m == 0 { format!("{h12}{ap}") } else { format!("{h12}:{m:02}{ap}") }
}

/// The sentence is about managing reminders already set (list, cancel, snooze) or sets a repeating one.
fn manage_ask(text: &str, now_of_day: u64) -> Option<Ask> {
    let t = text.trim();
    if t.split_whitespace().count() > 14 {
        return None;
    }
    if let Some(c) = SNOOZE_ASK.captures(t) {
        let secs = match (c.name("n"), c.name("u")) {
            (Some(n), Some(u)) => rel_secs(n.as_str(), u.as_str())?,
            _ => 600,
        };
        return Some(Ask::Snooze(secs.clamp(60, 6 * 3600)));
    }
    if CANCEL_ALL.is_match(t) {
        return Some(Ask::CancelAllReminders);
    }
    if let Some(c) = CANCEL_ASK.captures(t) {
        if c.name("all").is_some() && c.name("topic").is_none() {
            return Some(Ask::CancelAllReminders);
        }
        let topic = c.name("topic").map(|m| m.as_str().trim().to_string()).filter(|s| !s.is_empty());
        return Some(Ask::CancelReminder(topic));
    }
    if LIST_ASK.is_match(t) && !t.to_lowercase().contains("remind me") {
        return Some(Ask::ListReminders);
    }
    if let Some(c) = REMIND.captures(t) {
        return repeat_clause(c[1].trim(), now_of_day);
    }
    None
}

/// True for a whole sentence that lists, cancels or snoozes reminders or sets a repeating one (never started early).
pub fn is_manage_ask(text: &str) -> bool {
    let stripped = crate::voice::phrase::strip_name(text);
    let t = stripped.trim().trim_end_matches(['.', '!', '?']).trim();
    manage_ask(t, 0).is_some()
}

/// Words said back for the reminders still waiting: at most three, the rest counted.
pub fn reminders_line(items: &[Timed], now: u64, now_of_day: u64) -> String {
    let mut mine: Vec<&Timed> = items.iter().filter(|t| t.remind).collect();
    mine.sort_by_key(|t| t.at);
    if mine.is_empty() {
        return "You have no reminders.".to_string();
    }
    let say = |t: &Timed| format!("{}, {}", t.task, describe_when(t, now, now_of_day));
    let n = mine.len();
    let mut out = if n == 1 { format!("You have one reminder: {}.", say(mine[0])) } else { format!("You have {n} reminders: {}", mine.iter().take(3).map(|t| say(t)).collect::<Vec<_>>().join("; ")) };
    if n > 3 {
        out.push_str(&format!("; and {} more.", n - 3));
    } else if n > 1 {
        out.push('.');
    }
    out
}

/// "in 12 minutes", "at 3:30pm", "tomorrow at 9am", "every day at 9am".
fn describe_when(t: &Timed, now: u64, now_of_day: u64) -> String {
    let delay = t.at.saturating_sub(now);
    let clock = clock_words(t.clock.map_or((now_of_day + delay) % 86_400, u64::from));
    if t.repeat_secs == 86_400 {
        return format!("every day at {clock}");
    }
    if t.repeat_secs > 0 {
        return if t.repeat_secs % 3600 == 0 {
            if t.repeat_secs == 3600 { "every hour".to_string() } else { format!("every {} hours", t.repeat_secs / 3600) }
        } else {
            format!("every {} minutes", t.repeat_secs / 60)
        };
    }
    if delay < 3 * 3600 {
        return when_words(delay);
    }
    match (now_of_day + delay) / 86_400 {
        0 => format!("at {clock}"),
        1 => format!("tomorrow at {clock}"),
        d => format!("in {d} days"),
    }
}

/// Words that count for matching a topic to a reminder.
fn topic_words(s: &str) -> Vec<String> {
    const SKIP: &[&str] = &["the", "a", "an", "to", "my", "about", "that", "for", "on", "of", "and", "me", "it", "reminder", "reminders"];
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty() && !SKIP.contains(w)).map(str::to_owned).collect()
}

/// Remove one reminder from `items`: the best match for `topic`; with no topic, the one that just fired (`fired`) if still
/// listed, else the next due. None when nothing matches (a topic that matches nothing never removes something else).
pub fn remove_reminder(items: &mut Vec<Timed>, topic: Option<&str>, fired: Option<&Timed>) -> Option<Timed> {
    let at = match topic {
        Some(topic) => {
            let want = topic_words(topic);
            if want.is_empty() {
                return None;
            }
            let score = |t: &Timed| {
                let have = topic_words(&t.task);
                want.iter().filter(|w| have.iter().any(|h| h == *w || (w.len() > 3 && h.starts_with(w.as_str())) || (h.len() > 3 && w.starts_with(h.as_str())))).count()
            };
            let (idx, best) = items.iter().enumerate().filter(|(_, t)| t.remind).map(|(i, t)| (i, score(t))).max_by_key(|(_, s)| *s)?;
            (best > 0).then_some(idx)?
        }
        None => match fired.and_then(|f| items.iter().position(|t| t.remind && t.task == f.task)) {
            Some(i) => i,
            None => items.iter().enumerate().filter(|(_, t)| t.remind).min_by_key(|(_, t)| t.at).map(|(i, _)| i)?,
        },
    };
    Some(items.remove(at))
}

/// Split the list into what is due now and what stays; a repeating item that fired is put back for its next time
/// (once, however many gaps were missed).
pub fn split_due(list: Vec<Timed>, now: u64) -> (Vec<Timed>, Vec<Timed>) {
    let (due, mut keep): (Vec<_>, Vec<_>) = list.into_iter().partition(|t| t.at <= now);
    for d in &due {
        if d.repeat_secs > 0 {
            let mut next = d.at + d.repeat_secs;
            while next <= now {
                next += d.repeat_secs;
            }
            keep.push(Timed { at: next, ..d.clone() });
        }
    }
    keep.sort_by_key(|t| t.at);
    (due, keep)
}

/// The reminder that fired last (and when), for "snooze" and a bare "cancel the reminder".
static LAST_FIRED: Mutex<Option<(Timed, u64)>> = Mutex::new(None);

fn fired_lately(now: u64) -> Option<Timed> {
    LAST_FIRED.lock().unwrap_or_else(|e| e.into_inner()).clone().filter(|(_, at)| now.saturating_sub(*at) <= FIRED_WINDOW_SECS).map(|(t, _)| t)
}

pub fn reminders_spoken(now: u64, now_of_day: u64) -> String {
    let mut guard = TIMED.lock().unwrap_or_else(|e| e.into_inner());
    let list = guard.get_or_insert_with(|| load("schedule.json"));
    reminders_line(list, now, now_of_day)
}

/// Words said back after cancelling one ("Cancelled: call Jon.") or when none matched.
pub fn cancel_reminder(topic: Option<&str>, now: u64) -> String {
    let fired = fired_lately(now);
    let mut guard = TIMED.lock().unwrap_or_else(|e| e.into_inner());
    let list = guard.get_or_insert_with(|| load("schedule.json"));
    match remove_reminder(list, topic, fired.as_ref()) {
        Some(t) => {
            save("schedule.json", list);
            format!("Cancelled: {}.", t.task)
        }
        None if topic.is_some() => "I couldn't find a reminder like that.".to_string(),
        None => "You have no reminders to cancel.".to_string(),
    }
}

pub fn cancel_all_reminders() -> String {
    let mut guard = TIMED.lock().unwrap_or_else(|e| e.into_inner());
    let list = guard.get_or_insert_with(|| load("schedule.json"));
    let before = list.len();
    list.retain(|t| !t.remind);
    let n = before - list.len();
    save("schedule.json", list);
    match n {
        0 => "You have no reminders to cancel.".to_string(),
        1 => "Cancelled your one reminder.".to_string(),
        n => format!("Cancelled all {n} reminders."),
    }
}

/// "snooze": the reminder that fired in the last 30 minutes comes again after `secs`.
pub fn snooze(secs: u64, now: u64) -> String {
    let Some(t) = fired_lately(now) else { return "There is no reminder to snooze.".to_string() };
    add(Timed::once(now + secs, t.task.clone(), true));
    let mins = secs.div_ceil(60);
    if mins >= 120 { format!("Snoozed for {} hours.", mins / 60) } else { format!("Snoozed for {mins} minutes.") }
}

/// "<time phrase> <task>" at the front of the words.
fn timed_front(text: &str, now_of_day: u64) -> Option<(u64, String, bool)> {
    if let Some(c) = IN_REL.captures(text) {
        let delay = rel_secs(&c[1], &c[2])?;
        return Some((delay, c[3].trim().to_string(), false));
    }
    if let Some(c) = AT_ABS.captures(text) {
        let minute = c.get(3).map_or(Some(0), |m| m.as_str().parse().ok())?;
        let delay = until(c[2].parse().ok()?, minute, c.get(4).map(|m| m.as_str()), c.get(1).is_some() || c.get(5).is_some(), now_of_day)?;
        return Some((delay, c[6].trim().to_string(), true));
    }
    None
}

/// 1.6.27 (broad fixes): the time in the MIDDLE ("message Alan at 4pm saying hi", "open my email in 10 minutes and reply
/// to Jon"). Only a clear clock time (am/pm) or "in N minutes" counts, so "at 3 Main Street" is never a time.
static MID_REL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(.*?)\s+((?:in|after)\s+(?:an?|one|\d+|a couple of|two|three|five|ten|fifteen|twenty|thirty|forty five|half an)\s*(?:seconds?|secs?|minutes?|mins?|hours?|hrs?)|(?:tomorrow\s+)?at\s+\d{1,2}(?:[:.]\d{2})?\s*(?:am|pm|a\.m\.|p\.m\.)(?:\s+tomorrow)?)[,]?\s+(.+)$").unwrap()
});

/// "<task> <time phrase>" (the time at the end), or "<task> <time phrase> <rest of task>".
fn timed_back(text: &str, now_of_day: u64) -> Option<(u64, String, bool)> {
    if let Some(c) = TRAIL_REL.captures(text) {
        let (delay, _, by_clock) = timed_front(&format!("{} x", &c[2]), now_of_day)?;
        return Some((delay, c[1].trim().to_string(), by_clock));
    }
    let c = MID_REL.captures(text)?;
    let (delay, _, by_clock) = timed_front(&format!("{} x", &c[2]), now_of_day)?;
    Some((delay, format!("{} {}", c[1].trim(), c[3].trim()), by_clock))
}

/// Read a sentence for a timed task, reminder or routine. `now_of_day`: local seconds since midnight.
pub fn read(text: &str, now_of_day: u64) -> Option<Ask> {
    // FIX-CLASS time-in-the-question-read-as-a-schedule (1.6.26, Joel 21 Dec 2026 "show the weather in Bondi at 7 am
    // tomorrow" did nothing; round 50721297549 K20 log: "timed_set 98598s", "I'll do that in about 27 hours"): a time that
    // is WHAT is asked about (the weather, forecast, tide ... at 7am) is a question for now, never a task for later. A
    // note Jarvis wrote itself ("[The person kept talking ...") is never read for a time either.
    // OWNER: schedule.rs TEST: cargo test --lib time_in_the_question_
    // 1.6.27 (FIX-CLASS fix-only-covers-the-case-hit, FOUNDER-RULE Joel 21 Dec 2026: "all fixes and upgrades should be
    // broad so that they work for everything"): the 1.6.26 check only knew weather words, so "show me the traffic at 5pm"
    // or "draw Sydney at sunset at 8pm" still set a timer. Now the rule is about the SHAPE of the sentence, any subject:
    // a time at the END of a question or a show/draw/find ask is what is asked about; a time at the FRONT ("at 3pm open
    // ...", "in 10 minutes ..."), a doing verb ("open YouTube at 7am") or "remind" is when to act.
    // 1.6.29 (Joel 21 Dec 2026 5:22pm test log: the early task searched "Banda", the full reading "Check the weather in
    // Bondi at 7am tomorrow." became Jarvis's own "Correction, the full request is: ..." note, and that note set a 14-hour
    // timer instead of fixing the running search). Jarvis's own correction of a running task is never read for a time.
    // OWNER: schedule.rs TEST: cargo test --lib time_in_the_question_
    if text.trim_start().starts_with('[') || text.trim_start().starts_with("Correction, the full request is") {
        return None;
    }
    let text = text.trim().trim_end_matches(['.', '!', '?']).trim();
    let stripped = crate::voice::phrase::strip_name(text);
    let text = stripped.trim().trim_end_matches(['.', '!', '?']).trim();
    let text = text.strip_prefix("Jarvis, ").or_else(|| text.strip_prefix("Jarvis ")).unwrap_or(text);
    if let Some(ask) = manage_ask(text, now_of_day) {
        return Some(ask);
    }
    if let Some(c) = SAVE.captures(text) {
        return Some(Ask::SaveRoutine(c[1].trim().to_lowercase()));
    }
    if let Some(c) = REMIND.captures(text) {
        let rest = c[1].trim();
        let (delay, what, by_clock) = timed_front(rest, now_of_day).or_else(|| timed_back(rest, now_of_day))?;
        let what = what.trim_start_matches("to ").trim_start_matches("that ").trim().to_string();
        if what.is_empty() {
            return None;
        }
        return Some(Ask::Later { delay_secs: delay, task: what, remind: true, when: when_words(delay), by_clock });
    }
    let (delay, task, by_clock) = match timed_front(text, now_of_day) {
        Some(front) => front,
        None => {
            let back = timed_back(text, now_of_day)?;
            if asks_about_a_time(&back.1) {
                return None;
            }
            back
        }
    };
    if task.split_whitespace().count() < 2 || not_a_job(&task) {
        return None;
    }
    Some(Ask::Later { delay_secs: delay, task, remind: false, when: when_words(delay), by_clock })
}

/// What `read` finds in words to be acted on now. A timed task that is firing is never read again: "send Jon the notes
/// from the meeting at 2pm" would set itself for 2pm tomorrow instead of being done.
pub fn read_unless_fired(text: &str, fired: bool, now_of_day: u64) -> Option<Ask> {
    if fired { None } else { read(text, now_of_day) }
}

/// FIX-CLASS timer-with-no-job (1.6.46, Joel's record 22 Dec 2026: Jarvis's own "At 7am tomorrow in Bondi, due to heat" set a job
/// for 7am called "in Bondi, Due to Heat"). What is left after the time must start like something to do: a joining word, "the",
/// "is" ... means the time belonged to a statement or a question. OWNER: schedule.rs TEST: cargo test --lib timer_with_no_job
fn not_a_job(task: &str) -> bool {
    const NOT_FIRST: &[&str] = &["in", "at", "on", "near", "around", "for", "due", "of", "with", "from", "by", "is", "are", "was", "were", "it", "it's",
        "its", "the", "a", "an", "this", "that", "there", "there's", "or", "but", "because", "if", "i", "i'm", "he", "she", "they", "we"];
    let t = task.to_lowercase();
    let first = t.split_whitespace().find(|w| !["and", "please", "so", "then", "just"].contains(w)).unwrap_or("");
    NOT_FIRST.contains(&first.trim_matches(|c: char| !c.is_alphanumeric() && c != '\''))
}

/// 1.6.27: the words before a trailing time are a question or a show/draw/find ask (any subject: weather, traffic,
/// a flight, the sky, a picture), so the time is part of WHAT is asked, not when to act. A doing verb ("open", "send",
/// "play", "check my email") or an explicit schedule word keeps it a timed task.
pub fn asks_about_a_time(task: &str) -> bool {
    let t = format!(" {} ", task.to_lowercase().replace(|c: char| !c.is_alphanumeric() && c != '\'' && c != ' ', " "));
    const SCHEDULE: &[&str] = &[" remind ", " remember ", " do it ", " do that ", " timer ", " wake me ", " schedule ", " every ", " alarm "];
    if SCHEDULE.iter().any(|w| t.contains(w)) {
        return false;
    }
    if [" like at ", " like on ", " like in ", " like tomorrow ", " look like "].iter().any(|w| t.contains(w)) {
        return true;
    }
    let mut words = t.split_whitespace().peekable();
    const SKIP: &[&str] = &["jarvis", "hey", "ok", "okay", "please", "can", "could", "would", "will", "you", "now", "just", "so", "and"];
    let mut lead: Vec<&str> = Vec::new();
    while let Some(w) = words.peek() {
        if SKIP.contains(w) {
            lead.push(words.next().unwrap());
        } else {
            break;
        }
    }
    let Some(first) = words.next() else { return lead.iter().any(|w| ["will", "can", "could", "would"].contains(w)) };
    const QUESTION: &[&str] = &["what", "what's", "whats", "how", "how's", "hows", "when", "where", "which", "who", "why", "is", "are",
        "does", "do", "did", "should", "will", "won't", "was", "were", "any"];
    // 1.6.29 (same test: "Check the weather in Bondi at 7am tomorrow" set a timer): getting information to look at now
    // ("check", "get", "see", "look up", "pull up", "bring up", "view", "read") is a look ask, unless it is the person's
    // own thing ("check my email at 7am" stays a timed task). Any sentence about weather-like facts (weather, forecast,
    // traffic, tide, surf, sunrise, price ...) asks about the time it names, whatever the verb.
    const FACTS: &[&str] = &[" weather ", " forecast ", " temperature ", " temp ", " rain ", " wind ", " traffic ", " tide ", " tides ",
        " surf ", " swell ", " uv ", " sunrise ", " sunset ", " moon ", " price ", " prices ", " score ", " scores ", " exchange rate "];
    if FACTS.iter().any(|w| t.contains(w)) {
        return true;
    }
    if ["check", "get", "see", "view", "read", "pull", "bring", "lookup"].contains(&first)
        && !matches!(words.peek(), Some(&"my") | Some(&"our"))
        && !(matches!(words.peek(), Some(&"up")) && t.contains(" up my "))
    {
        return true;
    }
    const LOOK: &[&str] = &["show", "draw", "sketch", "paint", "animate", "picture", "illustrate", "display", "visualise", "visualize",
        "tell", "find", "search", "google", "describe", "explain", "predict", "forecast", "give", "map", "chart", "graph", "plot", "look"];
    // "can you ... ?" with no verb we know reads as a question only when the lead is "will" / "is" style.
    QUESTION.contains(&first) || LOOK.contains(&first)
}

/// Words that may become a timed task, reminder or routine: never started early from a half-heard reading.
pub fn looks_timed(text: &str) -> bool {
    let t = text.trim().to_lowercase();
    let t = t.strip_prefix("jarvis, ").or_else(|| t.strip_prefix("jarvis ")).unwrap_or(&t);
    ["remind", "remember th", "save th", "in ", "at ", "after ", "tomorrow", "snooze", "cancel the reminder", "cancel my reminder", "cancel all", "what are my reminders", "what reminders"].iter().any(|p| t.starts_with(p))
}

/// A routine name the person just said on its own ("morning", "run morning"), if one is saved.
pub fn routine_called(text: &str) -> Option<String> {
    let t = text.trim().trim_end_matches(['.', '!', '?']).trim().to_lowercase();
    let t = t.strip_prefix("jarvis, ").or_else(|| t.strip_prefix("jarvis ")).unwrap_or(&t).to_string();
    let name = RUN.captures(&t).map(|c| c[1].trim().to_string()).unwrap_or(t);
    routines().contains_key(&name).then_some(name)
}

// ---- storage ----

static TIMED: Mutex<Option<Vec<Timed>>> = Mutex::new(None);
static ROUTINES: Mutex<Option<BTreeMap<String, Vec<String>>>> = Mutex::new(None);

pub(crate) fn file(name: &str) -> Option<std::path::PathBuf> {
    if crate::testhook::enabled() {
        return std::env::var_os("JARVIS_TEST_SCHEDULE_DIR").map(|d| std::path::PathBuf::from(d).join(name));
    }
    let home = std::env::var_os("USERPROFILE")?;
    Some(std::path::PathBuf::from(home).join(".config").join("jarvis").join(name))
}

pub(crate) fn save<T: Serialize>(name: &str, value: &T) {
    if let Some(p) = file(name) {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = serde_json::to_string_pretty(value) {
            let _ = crate::settings::write_whole(&p, text);
        }
    }
}

pub(crate) fn load<T: for<'a> Deserialize<'a> + Default>(name: &str) -> T {
    file(name).and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn add(item: Timed) {
    let mut guard = TIMED.lock().unwrap_or_else(|e| e.into_inner());
    let list = guard.get_or_insert_with(|| load("schedule.json"));
    list.push(item);
    list.sort_by_key(|t| t.at);
    save("schedule.json", list);
}

/// A time said by the clock stays on the clock across a daylight saving change: near the time, `at` is put right against
/// the local clock (`at` was counted in seconds, so it would be an hour out, and a daily one for good).
fn keep_to_clock(list: &mut [Timed], now: u64, now_of_day: u64) -> bool {
    let mut moved = false;
    for t in list {
        let Some(clock) = t.clock else { continue };
        if t.at.abs_diff(now) > 2 * 3600 {
            continue;
        }
        // Seconds from now to that clock time, the short way round midnight.
        let diff = (i64::from(clock) - now_of_day as i64 + 43_200).rem_euclid(86_400) - 43_200;
        let at = now.saturating_add_signed(diff);
        if at.abs_diff(t.at) > 60 {
            t.at = at;
            moved = true;
        }
    }
    moved
}

/// A timed task found over an hour late (the laptop was closed) is named, not carried out: it may send something that
/// is no longer wanted. None: run it (or it is a reminder, which is only said).
pub fn missed_words(item: &Timed, now: u64) -> Option<String> {
    (!item.remind && now.saturating_sub(item.at) > 3600)
        .then(|| format!("I was off when this was due, so I haven't done it: {}. Say it again if you still want it.", item.task))
}

/// Everything due now, taken off the list (a repeating one is put back for its next time).
pub fn take_due(now: u64) -> Vec<Timed> {
    let mut guard = TIMED.lock().unwrap_or_else(|e| e.into_inner());
    let list = guard.get_or_insert_with(|| load("schedule.json"));
    // 1.6.46: a junk job saved by an older version ("in Bondi, Due to Heat") is taken off, never carried out.
    let before = list.len();
    list.retain(|t| t.remind || !not_a_job(&t.task));
    if list.len() != before {
        crate::testhook::log_always("timed_junk_dropped", &(before - list.len()).to_string());
        save("schedule.json", list);
    }
    if keep_to_clock(list, now, now_of_day()) {
        save("schedule.json", list);
    }
    if !list.iter().any(|t| t.at <= now) {
        return Vec::new();
    }
    let (due, keep) = split_due(std::mem::take(list), now);
    *list = keep;
    save("schedule.json", list);
    if let Some(last) = due.iter().rev().find(|t| t.remind) {
        *LAST_FIRED.lock().unwrap_or_else(|e| e.into_inner()) = Some((last.clone(), now));
    }
    due
}

pub fn routines() -> BTreeMap<String, Vec<String>> {
    let mut guard = ROUTINES.lock().unwrap_or_else(|e| e.into_inner());
    guard.get_or_insert_with(|| load("routines.json")).clone()
}

pub fn save_routine(name: &str, tasks: Vec<String>) {
    let mut guard = ROUTINES.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(|| load("routines.json"));
    map.insert(name.to_string(), tasks);
    save("routines.json", map);
}

/// One Claude task that runs a routine's steps in order.
pub fn routine_task(tasks: &[String]) -> String {
    let steps: Vec<String> = tasks.iter().enumerate().map(|(i, t)| format!("{}. {t}", i + 1)).collect();
    format!("Do these in order, each one fully: {}", steps.join(" "))
}

/// Local seconds since midnight.
#[cfg(target_os = "windows")]
pub fn now_of_day() -> u64 {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: GetLocalTime fills the struct it is given.
    let t = unsafe {
        let mut t = std::mem::zeroed();
        GetLocalTime(&mut t);
        t
    };
    u64::from(t.wHour) * 3600 + u64::from(t.wMinute) * 60 + u64::from(t.wSecond)
}

#[cfg(not(target_os = "windows"))]
pub fn now_of_day() -> u64 {
    now_unix() % 86_400
}

#[cfg(test)]
mod tests {
    #[test]
    fn timer_with_no_job_is_never_set() {
        for t in ["At 7am tomorrow in Bondi, Due to Heat.", "At 7am tomorrow the beach looks fine", "In 10 minutes it is dry", "At 3pm is it raining"] {
            assert!(read(t, 61_000).is_none(), "{t}");
        }
        for t in ["At 7am tomorrow open my email", "In 10 minutes close Chrome", "at 3pm message Alan saying hi"] {
            assert!(matches!(read(t, 30_000), Some(Ask::Later { .. })), "{t}");
        }
        assert!(matches!(read("remind me at 3pm the oven is on", 30_000), Some(Ask::Later { remind: true, .. })));
    }

    #[test]
    fn time_in_the_question_is_never_a_schedule() {
        for t in ["Show the weather in Bondi at 7 a.m. tomorrow.", "What's the weather at 7am tomorrow?", "Draw the forecast for Bondi at 7am tomorrow",
                  "What will it be like at 3pm?", "Check the weather in Bondi at 7am tomorrow.", "Check the weather in Bondi at 7 a.m. tomorrow",
                  "Correction, the full request is: Check the weather in Bondi at 7am tomorrow.", "Get the surf report for Manly at 6am",
                  "Pull up the forecast at 9am", "Look up the traffic at 5pm", "See what the tide is at 4pm", "[The person kept talking: their whole sentence was \"Show the weather in Bondi at 7 a.m. tomorrow.\".] x"] {
            assert!(super::read(t, 12 * 3600).is_none(), "{t}");
        }
        assert!(super::read("Open YouTube at 7am tomorrow", 12 * 3600).is_some(), "a real timed task still is one");
        assert!(super::read("Remind me at 7am tomorrow to check the weather", 12 * 3600).is_some(), "a reminder about the weather still is one");
    }

    /// 1.6.27: the same rule for every subject, not only weather (FOUNDER-RULE Joel 21 Dec 2026: broad fixes).
    #[test]
    fn time_in_the_question_any_subject() {
        for t in ["Show me the traffic on the M5 at 5pm", "Draw what Sydney Harbour looks like at 8pm", "Find flights to Melbourne at 7am tomorrow",
                  "What's on my calendar at 3pm?", "How busy is the gym at 6am", "Show me the train times at 8:15am", "Draw the night sky at 11pm",
                  "Tell me the tide times at Bondi at 6am", "Can you show me the stock price at 4pm", "Animate a sunrise at 6am over the beach",
                  "Who is playing at 7pm tonight", "What's on at 7pm at the Opera House", "Is the pool open at 6am tomorrow"] {
            assert!(super::read(t, 12 * 3600).is_none(), "{t}");
        }
        for t in ["Open YouTube at 7am tomorrow", "Send Jon the report at 5pm", "Play focus music at 2pm", "check my email at 9am",
                  "Remind me in 10 minutes to draw a rocket", "At 7am tomorrow show me the weather", "In 20 minutes draw a rocket",
                  "Open the news site at 6am", "Message Alan at 4pm saying hi", "open my email in 10 minutes and reply to Jon"] {
            assert!(super::read(t, 12 * 3600).is_some(), "still a timed task: {t}");
        }
    }

    use super::*;

    const TEN_AM: u64 = 10 * 3600;

    fn later(text: &str) -> (u64, String, bool) {
        match read(text, TEN_AM) {
            Some(Ask::Later { delay_secs, task, remind, .. }) => (delay_secs, task, remind),
            other => panic!("{text}: {other:?}"),
        }
    }

    #[test]
    fn reads_reminders_timed_tasks_and_routines() {
        assert_eq!(later("Remind me in 20 minutes to call Jon."), (1200, "call Jon".into(), true));
        assert_eq!(later("remind me to call Jon in 20 minutes"), (1200, "call Jon".into(), true));
        assert_eq!(later("remind me at 3pm to check the invoices"), (5 * 3600, "check the invoices".into(), true));
        assert_eq!(later("At 3 open my email and reply to Jon"), (5 * 3600, "open my email and reply to Jon".into(), false));
        assert_eq!(later("in 10 minutes open Spotify and play focus music"), (600, "open Spotify and play focus music".into(), false));
        assert_eq!(later("open the sales report at 9am"), (23 * 3600, "open the sales report".into(), false));
        assert_eq!(later("tomorrow at 9:30am open my calendar"), (23 * 3600 + 1800, "open my calendar".into(), false));
        assert_eq!(read("remember this as morning", TEN_AM), Some(Ask::SaveRoutine("morning".into())));
        assert_eq!(read("save these as my work routine", TEN_AM), Some(Ask::SaveRoutine("work".into())));
        // Plain tasks are not timed.
        assert_eq!(read("open chrome", TEN_AM), None);
        assert_eq!(read("scroll down a bit more", TEN_AM), None);
        assert_eq!(read("draw a rocket", TEN_AM), None);
        assert!(routine_task(&["open gmail".into(), "open discord".into()]).contains("1. open gmail 2. open discord"));
    }

    // ---- 1.6.44 idea 39: complete reminders ----

    #[test]
    fn reminders_list_cancel_snooze_and_every_are_read_locally() {
        for t in ["What are my reminders?", "what reminders do I have", "List my reminders", "Do I have any reminders", "Read out my reminders", "show me my reminders", "Jarvis, what are my reminders"] {
            assert_eq!(read(t, TEN_AM), Some(Ask::ListReminders), "{t}");
        }
        assert_eq!(read("Cancel the reminder.", TEN_AM), Some(Ask::CancelReminder(None)));
        assert_eq!(read("cancel my reminder", TEN_AM), Some(Ask::CancelReminder(None)));
        assert_eq!(read("Cancel my reminder about the invoices", TEN_AM), Some(Ask::CancelReminder(Some("the invoices".into()))));
        assert_eq!(read("cancel the reminder to call Jon", TEN_AM), Some(Ask::CancelReminder(Some("call Jon".into()))));
        assert_eq!(read("cancel all my reminders", TEN_AM), Some(Ask::CancelAllReminders));
        assert_eq!(read("snooze", TEN_AM), Some(Ask::Snooze(600)));
        assert_eq!(read("Snooze that.", TEN_AM), Some(Ask::Snooze(600)));
        assert_eq!(read("snooze for 5 minutes", TEN_AM), Some(Ask::Snooze(300)));
        assert_eq!(read("remind me again in 20 minutes", TEN_AM), Some(Ask::Snooze(1200)));
    }

    #[test]
    fn reminders_every_day_and_every_n_are_repeating() {
        match read("Remind me every day at 9am to check the invoices", TEN_AM) {
            Some(Ask::Every { first_delay, repeat_secs, task, when }) => {
                assert_eq!((first_delay, repeat_secs), (23 * 3600, 86_400));
                assert_eq!(task, "check the invoices");
                assert_eq!(when, "every day at 9am");
            }
            other => panic!("{other:?}"),
        }
        match read("remind me to call Jon every morning at 8:30", TEN_AM) {
            Some(Ask::Every { first_delay, task, when, .. }) => {
                assert_eq!(first_delay, 22 * 3600 + 1800);
                assert_eq!(task, "call Jon");
                assert_eq!(when, "every morning at 8:30am");
            }
            other => panic!("{other:?}"),
        }
        match read("remind me daily to stretch", TEN_AM) {
            Some(Ask::Every { first_delay, repeat_secs, .. }) => assert_eq!((first_delay, repeat_secs), (23 * 3600, 86_400)),
            other => panic!("{other:?}"),
        }
        match read("remind me every 2 hours to drink water", TEN_AM) {
            Some(Ask::Every { first_delay, repeat_secs, task, when }) => {
                assert_eq!((first_delay, repeat_secs, task.as_str(), when.as_str()), (7200, 7200, "drink water", "every 2 hours"));
            }
            other => panic!("{other:?}"),
        }
        // A spoken typo never makes a reminder that floods; a one-off still is a one-off.
        assert!(matches!(read("remind me every minute to blink", TEN_AM), None | Some(Ask::Later { .. })));
        assert_eq!(later("Remind me in 20 minutes to call Jon."), (1200, "call Jon".into(), true));
        // Questions about reminders and ordinary tasks are not reminder commands.
        assert_eq!(read("cancel", TEN_AM), None);
        assert_eq!(read("open my email", TEN_AM), None);
        assert_eq!(read("what is the weather", TEN_AM), None);
    }

    fn item(at: u64, task: &str) -> Timed {
        Timed::once(at, task.into(), true)
    }

    #[test]
    fn reminders_listed_aloud_short() {
        let now = 1_000_000;
        assert_eq!(reminders_line(&[], now, TEN_AM), "You have no reminders.");
        let one = [item(now + 1200, "call Jon")];
        assert_eq!(reminders_line(&one, now, TEN_AM), "You have one reminder: call Jon, in 20 minutes.");
        let mut many: Vec<Timed> = (1..=5).map(|i| item(now + i * 600, &format!("thing {i}"))).collect();
        many.push(Timed::once(now + 99, "a timed task".into(), false));
        let line = reminders_line(&many, now, TEN_AM);
        assert!(line.starts_with("You have 5 reminders: thing 1, in 10 minutes; thing 2"), "{line}");
        assert!(line.ends_with("; and 2 more."), "{line}");
        assert!(!line.contains("a timed task") && !line.contains('\u{2014}') && !line.contains('\u{2013}'));
        let daily = [Timed { at: now + 23 * 3600, task: "check the invoices".into(), remind: true, repeat_secs: 86_400, clock: None }];
        assert_eq!(reminders_line(&daily, now, TEN_AM), "You have one reminder: check the invoices, every day at 9am.");
        let later_today = [item(now + 5 * 3600, "pay rent")];
        assert_eq!(reminders_line(&later_today, now, TEN_AM), "You have one reminder: pay rent, at 3pm.");
    }

    #[test]
    fn reminders_cancel_matches_topic_or_the_one_that_fired() {
        let now = 1_000_000;
        let mut l = vec![item(now + 600, "call Jon"), item(now + 1200, "check the invoices"), Timed::once(now + 50, "open email".into(), false)];
        assert!(remove_reminder(&mut l, Some("the dentist"), None).is_none(), "no match removes nothing");
        assert_eq!(l.len(), 3);
        assert_eq!(remove_reminder(&mut l, Some("the invoices"), None).unwrap().task, "check the invoices");
        let fired = item(now - 5, "call Jon");
        assert_eq!(remove_reminder(&mut l, None, Some(&fired)).unwrap().task, "call Jon");
        // A timed task is never removed as a "reminder"; with none left the answer is None.
        assert!(remove_reminder(&mut l, None, None).is_none());
        assert_eq!(l.len(), 1);
        // With nothing fired the next due one goes.
        let mut l = vec![item(now + 900, "b"), item(now + 300, "a")];
        assert_eq!(remove_reminder(&mut l, None, None).unwrap().task, "a");
    }

    #[test]
    fn reminders_repeating_come_back_once_after_firing() {
        let now = 10_000_000;
        let day = Timed { at: now - 10, task: "stretch".into(), remind: true, repeat_secs: 86_400, clock: None };
        let missed = Timed { at: now - 3 * 86_400 - 10, task: "old".into(), remind: true, repeat_secs: 86_400, clock: None };
        let once = item(now - 1, "once");
        let future = item(now + 500, "later");
        let (due, keep) = split_due(vec![day.clone(), missed, once, future], now);
        assert_eq!(due.len(), 3);
        assert_eq!(keep.len(), 3, "later, stretch again, old again: {keep:?}");
        assert!(keep.iter().any(|t| t.task == "stretch" && t.at == now - 10 + 86_400));
        assert_eq!(keep.iter().filter(|t| t.task == "old").count(), 1);
        assert!(keep.iter().find(|t| t.task == "old").unwrap().at > now);
        assert!(!keep.iter().any(|t| t.task == "once"));
    }

    #[test]
    fn reminders_old_schedule_files_still_read() {
        let old = r#"[{"at":5,"task":"x","remind":true}]"#;
        let v: Vec<Timed> = serde_json::from_str(old).unwrap();
        assert_eq!(v[0].repeat_secs, 0);
    }

    #[test]
    fn reminders_clock_times_stay_on_the_clock_over_daylight_saving() {
        let now = 1_000_000;
        let daily = |at| Timed { at, task: "stretch".into(), remind: true, repeat_secs: 86_400, clock: Some(9 * 3600) };
        // Clocks went back: the count says it is due, the clock says 8am.
        let mut l = vec![daily(now)];
        assert!(keep_to_clock(&mut l, now, 8 * 3600));
        assert_eq!(l[0].at, now + 3600);
        // Clocks went forward: an hour still to count, but it is 9am now.
        let mut l = vec![daily(now + 3600)];
        assert!(keep_to_clock(&mut l, now, 9 * 3600));
        assert_eq!(l[0].at, now);
        // A wait ("in 10 minutes") and a time far off are left alone.
        let mut l = vec![item(now + 600, "tea"), daily(now + 40_000)];
        assert!(!keep_to_clock(&mut l, now, 8 * 3600));
        assert!(matches!(read("at 3pm open my email", TEN_AM), Some(Ask::Later { by_clock: true, .. })));
        assert!(matches!(read("in 10 minutes open my email", TEN_AM), Some(Ask::Later { by_clock: false, .. })));
        assert_eq!(Timed::once(0, "x".into(), true).kept_to_clock(true, 5 * 3600, TEN_AM).clock, Some(15 * 3600));
    }

    #[test]
    fn reminders_a_timed_task_missed_for_hours_is_not_carried_out() {
        let task = Timed::once(1000, "message Alan saying hi".into(), false);
        assert!(missed_words(&task, 1000 + 60).is_none());
        assert!(missed_words(&task, 1000 + 20 * 3600).unwrap().contains("message Alan saying hi"));
        assert!(missed_words(&item(1000, "call Jon"), 1000 + 20 * 3600).is_none(), "a reminder is only said");
    }

    #[test]
    fn reminders_a_fired_task_is_not_read_again() {
        let task = "send Jon the notes from the meeting at 2pm";
        assert!(read(task, TEN_AM).is_some(), "heard from him it is a timed task");
        assert!(read_unless_fired(task, true, TEN_AM).is_none());
    }

    #[test]
    fn reminders_a_task_about_a_reminder_is_not_the_reminder_list() {
        for t in ["Check my email for the payment reminder", "show me how to set a reminder in Outlook", "what did Jon say in the reminder he sent",
                  "check the reminder email"] {
            assert_eq!(read(t, TEN_AM), None, "{t}");
        }
        for t in ["tell me what my reminders are", "read me my reminders", "what reminders are set for today", "are there any reminders"] {
            assert_eq!(read(t, TEN_AM), Some(Ask::ListReminders), "{t}");
        }
    }

    #[test]
    fn reminders_clock_words() {
        assert_eq!(clock_words(9 * 3600), "9am");
        assert_eq!(clock_words(15 * 3600 + 1800), "3:30pm");
        assert_eq!(clock_words(0), "12am");
        assert_eq!(clock_words(12 * 3600), "12pm");
    }

    #[test]
    fn reminders_heard_with_asr_slips_still_match() {
        // K23: "Javas, what are my reminders?" was sent to Claude. Name slips, stops after the name, reminder's, plain forms.
        for t in ["Javas, what are my reminders?", "Jarvis. What are my reminders?", "Hey Jarvis, what are my reminders", "Javi's, what are my reminders?",
                  "what are my reminder's", "What's my reminders", "what reminders have I got", "Jarvis, list reminders", "Jarvis, do I have any reminders?"] {
            assert_eq!(read(t, TEN_AM), Some(Ask::ListReminders), "{t}");
            assert!(is_manage_ask(t), "{t}");
        }
        for t in ["Javas, cancel the reminder.", "Jarvis. Cancel the reminder", "jarvis, cancel the reminder", "Jarvis, cancel my reminder about John"] {
            assert!(matches!(read(t, TEN_AM), Some(Ask::CancelReminder(_))), "{t}");
        }
        assert_eq!(read("Javas, snooze", TEN_AM), Some(Ask::Snooze(600)));
        assert_eq!(later("Javas, remind me in two minutes to call John"), (120, "call John".into(), true));
    }
}
