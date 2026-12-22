//! 1.6.44 idea 37 (Joel 21 Dec 2026): "pick up where I left off" / "where was I". Jarvis keeps the last task and what was
//! open (the front window's title and app at each task) in ~/.config/jarvis/resume.json, written on each task and on exit,
//! so it survives a restart. The command hands that to Claude, which reopens it and carries on.
//! In tests nothing is read or written unless JARVIS_TEST_SCHEDULE_DIR names a folder (same rule as schedule.json).
//! OWNER: resume.rs TEST: cargo test --lib resume_

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

/// Most window titles kept.
const MAX_WINDOWS: usize = 6;

static ASK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:jarvis|please|hey|ok|okay|can you|could you)\s+)*(?:(?:pick|carry|continue|resume|go)\s+(?:back\s+)?(?:up\s+|on\s+)?(?:from\s+)?where\s+(?:i|we)\s+(?:left\s+off|stopped|were)|where\s+(?:was|were)\s+(?:i|we)|what\s+(?:was|were)\s+(?:i|we)\s+(?:doing|working on)(?:\s+(?:before|last|earlier|yesterday))?|(?:take|bring)\s+me\s+back\s+to\s+where\s+(?:i|we)\s+(?:left\s+off|were))(?:\s+(?:please|jarvis))*$").unwrap()
});

pub fn is_resume_ask(text: &str) -> bool {
    ASK.is_match(&crate::voice::phrase::norm(text))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    /// The last task, in the person's words.
    pub task: String,
    /// Unix seconds when it was said.
    pub at: u64,
    /// What was in front (window title, app), newest first.
    #[serde(default)]
    pub windows: Vec<String>,
}

impl Saved {
    /// A task was just said; `front` is the window in front of the person ("title (app)").
    pub fn note_task(&mut self, task: &str, front: Option<&str>, now: u64) {
        let task = task.trim();
        if task.is_empty() {
            return;
        }
        if task != self.task {
            // A new task starts a fresh list of what was open.
            self.windows.clear();
        }
        self.task = task.to_string();
        self.at = now;
        self.note_window(front);
    }

    /// The front window changed or Jarvis is closing.
    pub fn note_window(&mut self, front: Option<&str>) {
        let Some(front) = front.map(str::trim).filter(|f| !f.is_empty() && !f.to_lowercase().contains("jarvis")) else { return };
        self.windows.retain(|w| w != front);
        self.windows.insert(0, front.chars().take(120).collect());
        self.windows.truncate(MAX_WINDOWS);
    }
}

/// "12 minutes ago", "3 hours ago", "yesterday".
pub fn ago_words(secs: u64) -> String {
    match secs {
        0..=89 => "a moment ago".to_string(),
        90..=3599 => format!("{} minutes ago", secs / 60),
        3600..=86_399 => format!("{} hours ago", secs / 3600),
        86_400..=172_799 => "yesterday".to_string(),
        s => format!("{} days ago", s / 86_400),
    }
}

/// The task for Claude. None when there is nothing to pick up.
pub fn resume_task(saved: &Saved, now: u64) -> Option<String> {
    if saved.task.trim().is_empty() {
        return None;
    }
    let windows = if saved.windows.is_empty() { String::new() } else { format!(" What was open: {}.", saved.windows.join("; ")) };
    Some(format!(
        "Pick up where the person left off. Their last task was: \"{}\" ({}).{windows} Reopen what is missing (apps, tabs, pages) and bring it to the front, then carry on the task from where it stopped; if it was finished, say what was done. Say in one short line what you picked up. Do not send, post or buy anything.",
        saved.task.trim(),
        ago_words(now.saturating_sub(saved.at))
    ))
}

pub fn load() -> Saved {
    crate::schedule::load("resume.json")
}

pub fn save(saved: &Saved) {
    crate::schedule::save("resume.json", saved);
}

/// Load, note a task and the front window, save.
pub fn record(task: &str, front: Option<&str>, now: u64) {
    let mut s = load();
    s.note_task(task, front, now);
    save(&s);
}

/// Jarvis is closing: keep what is in front now.
pub fn on_exit(front: Option<&str>) {
    let mut s = load();
    if s.task.is_empty() {
        return;
    }
    s.note_window(front);
    save(&s);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_asks_are_read() {
        for t in ["Pick up where I left off", "pick up where I left off.", "Jarvis, where was I?", "where was I", "continue where I left off", "carry on where I left off",
                  "what was I doing", "what was I working on before", "Please pick up where we left off", "take me back to where I left off"] {
            assert!(is_resume_ask(t), "{t}");
        }
        for t in ["resume", "continue", "pick up the phone", "where is Bondi", "where was Jon born", "open my email", "what was the score"] {
            assert!(!is_resume_ask(t), "{t}");
        }
    }

    #[test]
    fn resume_keeps_last_task_and_what_was_open_and_survives_a_round_trip() {
        let mut s = Saved::default();
        s.note_task("Scroll down the recipe tabs", Some("Chocolate cake (Chrome)"), 1000);
        s.note_window(Some("Cookies (Chrome)"));
        s.note_window(Some("Jarvis pill"));
        s.note_window(Some("Chocolate cake (Chrome)"));
        assert_eq!(s.windows, vec!["Chocolate cake (Chrome)".to_string(), "Cookies (Chrome)".to_string()]);
        let json = serde_json::to_string(&s).unwrap();
        let back: Saved = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
        // A new task starts a new list.
        s.note_task("Open Spotify", Some("Spotify"), 2000);
        assert_eq!(s.windows, vec!["Spotify".to_string()]);
        // Old or partial files still read.
        assert_eq!(serde_json::from_str::<Saved>(r#"{"task":"x","at":1}"#).unwrap().windows.len(), 0);
    }

    #[test]
    fn resume_task_names_the_task_the_windows_and_the_time() {
        let mut s = Saved::default();
        assert!(resume_task(&s, 5000).is_none());
        s.note_task("Scroll the recipe tabs", Some("Chocolate cake (Chrome)"), 1000);
        let t = resume_task(&s, 1000 + 25 * 60).unwrap();
        assert!(t.contains("Scroll the recipe tabs") && t.contains("Chocolate cake (Chrome)") && t.contains("25 minutes ago"), "{t}");
        assert!(!t.contains('\u{2014}') && !t.contains('\u{2013}'));
        assert_eq!(ago_words(30), "a moment ago");
        assert_eq!(ago_words(2 * 86_400 + 5), "2 days ago");
        assert_eq!(ago_words(100_000), "yesterday");
    }

    #[test]
    fn resume_record_then_load_survives_a_restart() {
        // The real path (USERPROFILE\.config\jarvis\resume.json): written by one run, read by the next.
        let home = std::env::temp_dir().join(format!("jarvis-resume-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        unsafe { std::env::set_var("USERPROFILE", &home) };
        record("Scroll down to the recipe on both tabs", Some("Chocolate cake (Chrome)"), 1000);
        on_exit(Some("Cookies (Chrome)"));
        let again = load();
        assert_eq!(again.task, "Scroll down to the recipe on both tabs");
        assert_eq!(again.windows, vec!["Cookies (Chrome)".to_string(), "Chocolate cake (Chrome)".to_string()]);
        assert!(resume_task(&again, 1100).unwrap().contains("recipe on both tabs"));
        let _ = std::fs::remove_dir_all(&home);
    }
}
