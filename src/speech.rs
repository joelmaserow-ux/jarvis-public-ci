//! 1.6.20 (Joel 20 Dec 2026, ideas 5 and 32): Jarvis says a SHORT summary of its reply out loud in a calm
//! British voice (the voices built into Windows: no API key, no cost). FOUNDER-RULE Joel 20 Dec 2026 9:26pm:
//! "it should be a summarised update. It shouldn't be reading out paragraphs and paragraphs": at most one or
//! two short sentences are ever spoken. ~/.config/jarvis/quiet turns the voice off.
//! One PowerShell process stays open and speaks each line it is given, so only the first line pays its start-up.

use std::sync::{Mutex, OnceLock, mpsc};

use tokio::sync::oneshot;

/// The most words ever spoken for one reply.
pub const MAX_WORDS: usize = 30;

type Job = (String, oneshot::Sender<()>);
static SPEAKER: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();

fn flag(name: &str) -> bool {
    std::env::var_os("USERPROFILE")
        .map(|h| std::path::PathBuf::from(h).join(".config").join("jarvis").join(name))
        .is_some_and(|p| p.exists())
}

pub fn enabled() -> bool {
    !flag("quiet")
}

/// 1.6.21 idea 6: saying "Jarvis" wakes it from sleep unless switched off in the tray (the no-wake file).
/// Never in tests unless JARVIS_TEST_WAKE is set.
pub fn wake_wanted() -> bool {
    if crate::testhook::enabled() {
        return std::env::var_os("JARVIS_TEST_WAKE").is_some();
    }
    !flag("no-wake")
}

/// 1.6.20 idea 17: the "sir" manner is on unless switched off in the tray (the no-sir file).
pub fn sir_wanted() -> bool {
    !flag("no-sir")
}

/// Turn one of the ~/.config/jarvis switch files on or off ("quiet", "no-sir").
pub fn set_flag(name: &str, on: bool) {
    let Some(home) = std::env::var_os("USERPROFILE") else { return };
    let path = std::path::PathBuf::from(home).join(".config").join("jarvis").join(name);
    if on {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, "on");
    } else {
        let _ = std::fs::remove_file(path);
    }
}

/// The words to say for a reply: the first sentence or two, markdown and links stripped, at most MAX_WORDS.
pub fn summary(reply: &str) -> Option<String> {
    let plain: String = reply
        .replace(['*', '`', '#', '_'], "")
        .split_whitespace()
        .filter(|w| !w.starts_with("http"))
        .collect::<Vec<_>>()
        .join(" ");
    let plain = plain.trim();
    if plain.is_empty() {
        return None;
    }
    let mut out = String::new();
    let mut sentences = 0;
    for (i, ch) in plain.char_indices() {
        out.push(ch);
        if matches!(ch, '.' | '!' | '?') && plain[i + ch.len_utf8()..].starts_with(' ') {
            sentences += 1;
            if sentences == 2 || out.split_whitespace().count() >= MAX_WORDS / 2 {
                break;
            }
        }
    }
    let words: Vec<&str> = out.split_whitespace().collect();
    let mut said = words[..words.len().min(MAX_WORDS)].join(" ");
    if words.len() > MAX_WORDS {
        said.push_str(".");
    }
    Some(said)
}

/// Say the words. `done` fires when speaking has finished (or could not start), so the mic can come back on.
pub fn say(words: String) -> oneshot::Receiver<()> {
    let (tx, rx) = oneshot::channel();
    if crate::testhook::enabled() {
        crate::testhook::log_always("speak", &words);
        let _ = tx.send(());
        return rx;
    }
    let speaker = SPEAKER.get_or_init(|| Mutex::new(start()));
    let _ = speaker.lock().unwrap_or_else(|e| e.into_inner()).send((words, tx));
    rx
}

#[cfg(target_os = "windows")]
fn start() -> mpsc::Sender<Job> {
    let (tx, rx) = mpsc::channel::<Job>();
    std::thread::spawn(move || {
        use std::io::{BufRead, BufReader, Write};
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // Calm British voice: a British male voice if installed (George, Ryan), else any en-GB voice, else the default.
        let script = r#"
Add-Type -AssemblyName System.Speech
$s = New-Object System.Speech.Synthesis.SpeechSynthesizer
$v = $s.GetInstalledVoices() | ForEach-Object { $_.VoiceInfo } | Where-Object { $_.Culture.Name -eq 'en-GB' }
$m = $v | Where-Object { $_.Gender -eq 'Male' } | Select-Object -First 1
if (-not $m) { $m = $v | Select-Object -First 1 }
if ($m) { $s.SelectVoice($m.Name) }
$s.Rate = 1
[Console]::Out.WriteLine('ready'); [Console]::Out.Flush()
while (($l = [Console]::In.ReadLine()) -ne $null) { try { $s.Speak($l) } catch {} ; [Console]::Out.WriteLine('done'); [Console]::Out.Flush() }
"#;
        let child = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn();
        let Ok(mut child) = child else {
            for (_, done) in rx {
                let _ = done.send(());
            }
            return;
        };
        let mut stdin = child.stdin.take();
        let mut lines = child.stdout.take().map(|o| BufReader::new(o).lines());
        for (words, done) in rx {
            let line = words.replace(['\r', '\n'], " ");
            let ok = stdin.as_mut().is_some_and(|i| writeln!(i, "{line}").and_then(|_| i.flush()).is_ok());
            if ok && let Some(lines) = lines.as_mut() {
                // Skip the start-up 'ready', wait for this line's 'done'.
                for l in lines.by_ref() {
                    match l {
                        Ok(l) if l.trim() == "done" => break,
                        Ok(_) => continue,
                        Err(_) => break,
                    }
                }
            }
            let _ = done.send(());
        }
        let _ = child.kill();
    });
    tx
}

#[cfg(not(target_os = "windows"))]
fn start() -> mpsc::Sender<Job> {
    let (tx, rx) = mpsc::channel::<Job>();
    std::thread::spawn(move || {
        for (_, done) in rx {
            let _ = done.send(());
        }
    });
    tx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_reads_out_paragraphs() {
        let long = "Done, sir. I opened Gmail and wrote the reply to Jon. It says the meeting moved to Tuesday. \
                    I also checked the calendar and there are three more things on it this week that you should know about.";
        let s = summary(long).unwrap();
        assert_eq!(s, "Done, sir. I opened Gmail and wrote the reply to Jon.");
        let wall = "word ".repeat(200);
        assert!(summary(&wall).unwrap().split_whitespace().count() <= MAX_WORDS);
        assert_eq!(summary("**Opened** https://x.com the page.").unwrap(), "Opened the page.");
        assert!(summary("  ").is_none());
    }
}
