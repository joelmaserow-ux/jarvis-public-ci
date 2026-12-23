//! 1.6.19 (Joel 20 Dec 2026, ideas 9 and 10): the last tasks Jarvis ran, newest first.
//! "do that again" reruns the newest; the tray menu lists up to ten to tap and rerun.
//! Kept in ~/.config/jarvis/history.txt (one task per line) so it survives a restart. Never in tests
//! unless JARVIS_TEST_HISTORY names a file.

use std::sync::Mutex;

pub const KEEP: usize = 10;

static TASKS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static LOADED: std::sync::Once = std::sync::Once::new();

fn path() -> Option<std::path::PathBuf> {
    if crate::testhook::enabled() {
        return std::env::var_os("JARVIS_TEST_HISTORY").map(Into::into);
    }
    let home = std::env::var_os("USERPROFILE")?;
    Some(std::path::PathBuf::from(home).join(".config").join("jarvis").join("history.txt"))
}

fn load() {
    LOADED.call_once(|| {
        if let Some(text) = path().and_then(|p| std::fs::read_to_string(p).ok()) {
            let mut tasks = TASKS.lock().unwrap_or_else(|e| e.into_inner());
            *tasks = text.lines().map(str::trim).filter(|l| !l.is_empty()).take(KEEP).map(str::to_owned).collect();
        }
    });
}

/// Push a task to the front (a repeat moves to the front instead of appearing twice).
pub fn record(task: &str) {
    let task = task.trim().replace(['\n', '\r'], " ");
    if task.is_empty() {
        return;
    }
    load();
    let snapshot = {
        let mut tasks = TASKS.lock().unwrap_or_else(|e| e.into_inner());
        add(&mut tasks, task);
        tasks.join("\n")
    };
    if let Some(p) = path() {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = crate::settings::write_whole(&p, snapshot);
    }
}

fn add(tasks: &mut Vec<String>, task: String) {
    tasks.retain(|t| !t.eq_ignore_ascii_case(&task));
    tasks.insert(0, task);
    tasks.truncate(KEEP);
}

/// Newest first, at most ten.
pub fn recent() -> Vec<String> {
    load();
    TASKS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn last() -> Option<String> {
    recent().into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_first_no_duplicates_capped_at_ten() {
        let mut t = Vec::new();
        for i in 0..12 {
            add(&mut t, format!("task {i}"));
        }
        add(&mut t, "TASK 5".into());
        assert_eq!(t.len(), KEEP);
        assert_eq!(t[0], "TASK 5");
        assert_eq!(t.iter().filter(|x| x.eq_ignore_ascii_case("task 5")).count(), 1);
        assert_eq!(t[1], "task 11");
    }
}
