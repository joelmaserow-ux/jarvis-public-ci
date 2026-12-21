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
}

/// What a sentence asks for, read locally.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    Later { delay_secs: u64, task: String, remind: bool, when: String },
    SaveRoutine(String),
    RunRoutine(String),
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

/// "<time phrase> <task>" at the front of the words.
fn timed_front(text: &str, now_of_day: u64) -> Option<(u64, String)> {
    if let Some(c) = IN_REL.captures(text) {
        let delay = rel_secs(&c[1], &c[2])?;
        return Some((delay, c[3].trim().to_string()));
    }
    if let Some(c) = AT_ABS.captures(text) {
        let minute = c.get(3).map_or(Some(0), |m| m.as_str().parse().ok())?;
        let delay = until(c[2].parse().ok()?, minute, c.get(4).map(|m| m.as_str()), c.get(1).is_some() || c.get(5).is_some(), now_of_day)?;
        return Some((delay, c[6].trim().to_string()));
    }
    None
}

/// 1.6.27 (broad fixes): the time in the MIDDLE ("message Alan at 4pm saying hi", "open my email in 10 minutes and reply
/// to Jon"). Only a clear clock time (am/pm) or "in N minutes" counts, so "at 3 Main Street" is never a time.
static MID_REL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(.*?)\s+((?:in|after)\s+(?:an?|one|\d+|a couple of|two|three|five|ten|fifteen|twenty|thirty|forty five|half an)\s*(?:seconds?|secs?|minutes?|mins?|hours?|hrs?)|(?:tomorrow\s+)?at\s+\d{1,2}(?:[:.]\d{2})?\s*(?:am|pm|a\.m\.|p\.m\.)(?:\s+tomorrow)?)[,]?\s+(.+)$").unwrap()
});

/// "<task> <time phrase>" (the time at the end), or "<task> <time phrase> <rest of task>".
fn timed_back(text: &str, now_of_day: u64) -> Option<(u64, String)> {
    if let Some(c) = TRAIL_REL.captures(text) {
        let (delay, _) = timed_front(&format!("{} x", &c[2]), now_of_day)?;
        return Some((delay, c[1].trim().to_string()));
    }
    let c = MID_REL.captures(text)?;
    let (delay, _) = timed_front(&format!("{} x", &c[2]), now_of_day)?;
    Some((delay, format!("{} {}", c[1].trim(), c[3].trim())))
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
    let text = text.strip_prefix("Jarvis, ").or_else(|| text.strip_prefix("Jarvis ")).unwrap_or(text);
    if let Some(c) = SAVE.captures(text) {
        return Some(Ask::SaveRoutine(c[1].trim().to_lowercase()));
    }
    if let Some(c) = REMIND.captures(text) {
        let rest = c[1].trim();
        let (delay, what) = timed_front(rest, now_of_day).or_else(|| timed_back(rest, now_of_day))?;
        let what = what.trim_start_matches("to ").trim_start_matches("that ").trim().to_string();
        if what.is_empty() {
            return None;
        }
        return Some(Ask::Later { delay_secs: delay, task: what, remind: true, when: when_words(delay) });
    }
    let (delay, task) = match timed_front(text, now_of_day) {
        Some(front) => front,
        None => {
            let back = timed_back(text, now_of_day)?;
            if asks_about_a_time(&back.1) {
                return None;
            }
            back
        }
    };
    if task.split_whitespace().count() < 2 {
        return None;
    }
    Some(Ask::Later { delay_secs: delay, task, remind: false, when: when_words(delay) })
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
    ["remind", "remember th", "save th", "in ", "at ", "after ", "tomorrow"].iter().any(|p| t.starts_with(p))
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
            let _ = std::fs::write(p, text);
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

/// Everything due now, taken off the list.
pub fn take_due(now: u64) -> Vec<Timed> {
    let mut guard = TIMED.lock().unwrap_or_else(|e| e.into_inner());
    let list = guard.get_or_insert_with(|| load("schedule.json"));
    if !list.iter().any(|t| t.at <= now) {
        return Vec::new();
    }
    let (due, keep): (Vec<_>, Vec<_>) = list.drain(..).partition(|t| t.at <= now);
    *list = keep;
    save("schedule.json", list);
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
}
