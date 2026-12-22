//! 1.6.34 Jarvis's own memory. FOUNDER-RULE Joel 21 Dec 2026 9:05pm: "I shouldn't have to say, 'from now on.' It just
//! has to have a memory and has to talk to me like an agent would or be like an agent, where it learns stuff and it can
//! put stuff into its memory". The brain adds "remember": ["..."] (and "forget": ["..."]) to any reply when it learns
//! something lasting about the person: a preference, a correction of how it did something, a fact about him, his people,
//! places or apps, or a way he wants a job done. No trigger words needed. Every new task carries the saved lines, so the
//! next task (and the next day, after restarts and updates) follows them.
//! OWNER: models/brain/memory.rs TEST: cargo test --lib memory_

use serde_json::Value;
use std::path::PathBuf;

/// Most lines kept; the oldest go first when full.
const MAX_LINES: usize = 80;
/// Longest single line kept.
const MAX_LINE: usize = 240;

fn file() -> PathBuf {
    #[cfg(test)]
    {
        std::env::temp_dir().join(format!("jarvis-memory-test-{:?}.txt", std::thread::current().id()))
    }
    #[cfg(not(test))]
    {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(|p| PathBuf::from(p).join("Jarvis"))
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share").join("Jarvis")))
            .unwrap_or_else(|| std::env::temp_dir().join("jarvis"));
        let _ = std::fs::create_dir_all(&base);
        base.join("memory.txt")
    }
}

fn norm(s: &str) -> String {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// The saved lines, oldest first.
pub fn lines() -> Vec<String> {
    std::fs::read_to_string(file())
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

fn save(lines: &[String]) {
    let path = file();
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, lines.join("\n") + "\n").is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// Words the memory leans on when one line contradicts an older one about the same thing ("dark mode" vs "light mode"):
/// the newer line wins, so the older one goes.
fn same_subject(a: &str, b: &str) -> bool {
    let wa: std::collections::HashSet<_> = norm(a).split(' ').filter(|w| w.len() > 3).map(str::to_owned).collect();
    let wb: std::collections::HashSet<_> = norm(b).split(' ').filter(|w| w.len() > 3).map(str::to_owned).collect();
    if wa.is_empty() || wb.is_empty() {
        return false;
    }
    let shared = wa.intersection(&wb).count();
    // Most of the shorter line AND two thirds of the longer: a short new line never erases an unrelated long one.
    shared * 10 >= wa.len().min(wb.len()) * 8 && shared * 3 >= wa.len().max(wb.len()) * 2
}

/// Saves new lines and drops forgotten ones; returns how many lines changed.
pub fn learn(remember: &[String], forget: &[String]) -> usize {
    let mut have = lines();
    let before = have.clone();
    for f in forget {
        let f = norm(f);
        if f.is_empty() {
            continue;
        }
        have.retain(|l| !norm(l).contains(&f) && !f.contains(&norm(l)));
    }
    for r in remember {
        let r: String = r.trim().chars().take(MAX_LINE).collect();
        if r.is_empty() {
            continue;
        }
        let n = norm(&r);
        if have.iter().any(|l| norm(l) == n) {
            continue;
        }
        have.retain(|l| !same_subject(l, &r));
        have.push(r);
    }
    if have.len() > MAX_LINES {
        let cut = have.len() - MAX_LINES;
        have.drain(..cut);
    }
    if have != before {
        save(&have);
    }
    have.iter().filter(|l| !before.contains(l)).count() + before.iter().filter(|l| !have.contains(l)).count()
}

fn strings(v: &Value) -> Vec<String> {
    match v {
        Value::String(s) => vec![s.clone()],
        Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect(),
        _ => vec![],
    }
}

/// Reads "remember" / "forget" from the brain's raw reply and stores them.
pub fn apply_reply(text: &str) {
    let Some(object) = text
        .find('{')
        .zip(text.rfind('}'))
        .and_then(|(a, b)| (a < b).then(|| &text[a..=b]))
        .and_then(|j| serde_json::from_str::<Value>(j).ok())
    else {
        return;
    };
    let remember = strings(&object["remember"]);
    let forget = strings(&object["forget"]);
    if remember.is_empty() && forget.is_empty() {
        return;
    }
    let changed = learn(&remember, &forget);
    crate::testhook::log_always("memory_learned", &format!("{changed} changed: {}", remember.join(" | ")));
}

/// The block that goes at the top of every new task.
pub fn header() -> String {
    let have = lines();
    if have.is_empty() {
        return String::new();
    }
    format!(
        "YOUR MEMORY (what you have learned about him; follow every line unless this task says otherwise):\n- {}\n",
        have.join("\n- ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reset() {
        let _ = std::fs::remove_file(file());
    }

    #[test]
    fn memory_keeps_what_it_learns_and_shows_it_on_the_next_task() {
        reset();
        apply_reply(r#"{"calls":[],"say":"Done.","remember":["He likes answers spoken, not typed."]}"#);
        assert!(header().contains("He likes answers spoken, not typed."));
        reset();
    }

    #[test]
    fn memory_newer_line_on_the_same_subject_replaces_the_older() {
        reset();
        learn(&["Open YouTube videos in theatre mode.".into()], &[]);
        learn(&["Open YouTube videos in full screen mode.".into()], &[]);
        let l = lines();
        assert_eq!(l.len(), 1, "{l:?}");
        assert!(l[0].contains("full screen"));
        reset();
    }

    #[test]
    fn memory_a_short_new_line_does_not_erase_an_unrelated_one() {
        reset();
        learn(&["His mum is Karen and he messages her on WhatsApp.".into()], &[]);
        learn(&["Use WhatsApp.".into()], &[]);
        assert_eq!(lines().len(), 2);
        reset();
    }

    #[test]
    fn memory_forget_removes_it_and_duplicates_are_not_saved() {
        reset();
        learn(&["His gym is Fitness First Bondi.".into(), "His gym is Fitness First Bondi.".into()], &[]);
        assert_eq!(lines().len(), 1);
        learn(&[], &["gym is Fitness First Bondi".into()]);
        assert!(lines().is_empty());
        assert_eq!(header(), "");
        reset();
    }

    #[test]
    fn memory_reply_without_memory_changes_nothing() {
        reset();
        apply_reply(r#"{"calls":[{"name":"stop","args":{}}],"say":"ok"}"#);
        assert!(lines().is_empty());
        reset();
    }
}
