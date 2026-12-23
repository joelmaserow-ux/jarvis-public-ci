//! Open an app by name. Ported from the Python build (app/launcher.py).
//!
//! Order tried for a name:
//!   1. Start-menu shortcuts (.lnk, .url) for all users and this user, best name match
//!   2. Store and built-in apps from PowerShell `Get-StartApps` (Calculator, Settings, Photos ...)
//!
//! `best_match` is pure and tested everywhere; the launching part is Windows only.

fn normalise(s: &str) -> String {
    let mapped: String = s
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' })
        .collect();
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != *cb);
            cur.push((prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

fn similarity(a: &str, b: &str) -> f64 {
    let longest = a.chars().count().max(b.chars().count());
    if longest == 0 {
        return 1.0;
    }
    1.0 - levenshtein(a, b) as f64 / longest as f64
}

/// Pick the closest name. Exact, then starts-with, then contains (as whole words), then fuzzy.
pub fn best_match<'a>(query: &str, names: &'a [String], cutoff: f64) -> Option<&'a String> {
    let q = normalise(query);
    if q.is_empty() {
        return None;
    }
    let normed: Vec<(&'a String, String)> = names.iter().map(|n| (n, normalise(n))).collect();
    if let Some((n, _)) = normed.iter().find(|(_, nn)| *nn == q) {
        return Some(*n);
    }
    let shortest = |matches: &dyn Fn(&str) -> bool| -> Option<&'a String> {
        normed
            .iter()
            .filter(|(_, nn)| matches(nn))
            .map(|(n, _)| *n)
            .min_by_key(|n| n.len())
    };
    if let Some(n) = shortest(&|nn| nn.starts_with(&q)) {
        return Some(n);
    }
    if let Some(n) = shortest(&|nn| nn.split(' ').any(|w| w == q) || format!(" {nn}").contains(&format!(" {q}"))) {
        return Some(n);
    }
    normed
        .iter()
        .map(|(n, nn)| (*n, similarity(&q, nn)))
        .filter(|(_, score)| *score >= cutoff)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(n, _)| n)
}

#[cfg(target_os = "windows")]
pub use windows::{launch, resolve, warm};

/// Jarvis 1.5.32 (Joel 20 Dec 2026 11:29am: "I told it to open WhatsApp and it went to the website not the app ...
/// even though the app was in the taskbar"): no installed apps off Windows.
#[cfg(not(target_os = "windows"))]
pub fn resolve(_name: &str, _exact: bool, _wait: bool) -> Option<(String, std::ffi::OsString)> {
    None
}
#[cfg(not(target_os = "windows"))]
pub fn warm() {}

/// The installed name a spoken name means. `exact` = same words only; else close names count too.
pub fn pick<'a>(query: &str, names: &'a [String], exact: bool) -> Option<&'a String> {
    if exact { exact_match(query, names) } else { best_match(query, names, 0.6) }
}

/// The exact installed-app name for a spoken name ("whatsapp" -> "WhatsApp"): same letters and words only, so
/// "open youtube" never starts a "YouTube Music" app.
pub fn exact_match<'a>(query: &str, names: &'a [String]) -> Option<&'a String> {
    let q = normalise(query);
    let q2 = q.replace(' ', "");
    if q.is_empty() {
        return None;
    }
    names.iter().find(|n| {
        let nn = normalise(n);
        nn == q || nn.replace(' ', "") == q2
    })
}

#[cfg(target_os = "windows")]
mod windows {
    use std::{
        collections::BTreeMap,
        fs,
        os::windows::process::CommandExt,
        path::{Path, PathBuf},
        process::{Command, Stdio},
    };

    use super::{best_match, pick};
    use std::ffi::OsString;
    use std::sync::OnceLock;

    /// Installed apps (Start-menu shortcuts first, then Store apps), read once in the background at start-up:
    /// Get-StartApps takes 1-2 s, which must never sit inside an "open WhatsApp".
    static INSTALLED: OnceLock<Vec<(String, OsString)>> = OnceLock::new();

    fn installed() -> &'static [(String, OsString)] {
        INSTALLED.get_or_init(|| {
            let mut all: Vec<(String, OsString)> =
                shortcuts().into_iter().map(|(n, p)| (n, p.into_os_string())).collect();
            for (n, id) in start_apps() {
                if !all.iter().any(|(m, _)| m.eq_ignore_ascii_case(&n)) {
                    all.push((n, OsString::from(format!("shell:AppsFolder\\{id}"))));
                }
            }
            all
        })
    }

    static SHORTCUTS: OnceLock<Vec<(String, OsString)>> = OnceLock::new();

    fn shortcut_list() -> &'static [(String, OsString)] {
        SHORTCUTS.get_or_init(|| shortcuts().into_iter().map(|(n, p)| (n, p.into_os_string())).collect())
    }

    pub fn warm() {
        let _ = std::thread::Builder::new().name("apps-warm".into()).spawn(|| {
            let _ = shortcut_list();
            let _ = installed();
        });
    }

    /// The installed app for a name and what explorer.exe opens for it. `exact` = same words only;
    /// `wait` = false answers None while the list is still loading (the instant path never waits).
    pub fn resolve(name: &str, exact: bool, wait: bool) -> Option<(String, OsString)> {
        // 1.6.9 (Joel 20 Dec 2026: "I asked it to message you in Discord and then it opened the website initially but
        // it corrected itself and went to the app. It shouldn't be making those mistakes because that costs time"):
        // while the full list (Get-StartApps, 1-2 s) is still loading, the Start-menu shortcuts alone (a quick folder
        // read) still answer, so a fresh start or update never sends "open Discord" to the website.
        let list = if wait { installed() } else { INSTALLED.get().map(Vec::as_slice).unwrap_or_else(shortcut_list) };
        let names: Vec<String> = list.iter().map(|(n, _)| n.clone()).collect();
        let hit = pick(name, &names, exact)?;
        list.iter().find(|(n, _)| n == hit).cloned()
    }

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn shortcuts() -> BTreeMap<String, PathBuf> {
        let mut roots = Vec::new();
        for var in ["ProgramData", "APPDATA"] {
            if let Some(base) = std::env::var_os(var) {
                roots.push(Path::new(&base).join(r"Microsoft\Windows\Start Menu\Programs"));
            }
        }
        let mut found = BTreeMap::new();
        let mut stack = roots;
        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
                if ext != "lnk" && ext != "url" {
                    continue;
                }
                let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
                let lower = name.to_lowercase();
                if ["uninstall", "readme", "help", "documentation", "release notes"]
                    .iter()
                    .any(|w| lower.contains(w))
                {
                    continue;
                }
                found.entry(name).or_insert(path);
            }
        }
        found
    }

    fn start_apps() -> BTreeMap<String, String> {
        let mut found = BTreeMap::new();
        let out = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-StartApps | ForEach-Object { $_.Name + \"`t\" + $_.AppID }",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        if let Ok(out) = out {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                if let Some((name, id)) = line.split_once('\t') {
                    found.entry(name.trim().to_string()).or_insert(id.trim().to_string());
                }
            }
        }
        found
    }

    fn open(target: &std::ffi::OsStr) -> Result<(), String> {
        Command::new("explorer.exe")
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map(drop)
            .map_err(|e| e.to_string())
    }

    /// Returns a plain sentence saying what was opened, or an error when no app matches.
    /// `exact` (a spoken "open X" for a name Jarvis does not know): only that app, never a close name, so
    /// "open youtube" goes to the website or Claude rather than starting "YouTube Music".
    pub fn launch(name: &str, exact: bool) -> Result<String, String> {
        if let Some((hit, target)) = resolve(name, exact, true) {
            open(&target)?;
            return Ok(format!("opened '{hit}'"));
        }
        if exact {
            return Err(format!("no app called '{name}' found"));
        }
        let links = shortcuts();
        let names: Vec<String> = links.keys().cloned().collect();
        if let Some(hit) = best_match(name, &names, 0.6) {
            open(links[hit].as_os_str())?;
            return Ok(format!("opened '{hit}' from the Start menu"));
        }
        let apps = start_apps();
        let names: Vec<String> = apps.keys().cloned().collect();
        if let Some(hit) = best_match(name, &names, 0.6) {
            open(format!("shell:AppsFolder\\{}", apps[hit]).as_ref())?;
            return Ok(format!("opened '{hit}' (Windows app)"));
        }
        Err(format!("no app called '{name}' found"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn exact_beats_prefix_beats_contains() {
        let n = names(&["Spotify", "Spotify Helper Tools", "Claude", "Google Chrome", "Chrome Remote Desktop"]);
        assert_eq!(best_match("spotify", &n, 0.6).unwrap(), "Spotify");
        assert_eq!(best_match("chrome", &n, 0.6).unwrap(), "Chrome Remote Desktop");
        assert_eq!(best_match("google", &n, 0.6).unwrap(), "Google Chrome");
        assert_eq!(best_match("remote", &n, 0.6).unwrap(), "Chrome Remote Desktop");
    }

    #[test]
    fn an_exact_launch_never_takes_a_close_name() {
        let n = names(&["Mail", "Teams", "YouTube Music", "WhatsApp"]);
        for said in ["gmail", "youtube", "steam"] {
            assert_eq!(pick(said, &n, true), None, "{said}");
        }
        assert_eq!(pick("whats app", &n, true).unwrap(), "WhatsApp");
        assert_eq!(pick("youtube", &n, false).unwrap(), "YouTube Music");
    }

    #[test]
    fn fuzzy_catches_a_mishearing_and_rejects_nonsense() {
        let n = names(&["Notepad", "Calculator"]);
        assert_eq!(best_match("calculater", &n, 0.6).unwrap(), "Calculator");
        assert!(best_match("zzzzzz", &n, 0.6).is_none());
        assert!(best_match("", &n, 0.6).is_none());
    }
}
