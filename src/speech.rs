//! 1.6.20 (Joel 20 Dec 2026, ideas 5 and 32): Jarvis says a SHORT summary of its reply out loud in a calm
//! British voice (the voices built into Windows: no API key, no cost). FOUNDER-RULE Joel 20 Dec 2026 9:26pm:
//! "it should be a summarised update. It shouldn't be reading out paragraphs and paragraphs": at most one or
//! two short sentences are ever spoken. ~/.config/jarvis/quiet turns the voice off.
//! One PowerShell process stays open and speaks each line it is given, so only the first line pays its start-up.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};

use tokio::sync::oneshot;

/// The most words ever spoken for one reply.
pub const MAX_WORDS: usize = 30;

type Job = (String, oneshot::Sender<()>);
static SPEAKER: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
/// The voice process now speaking (0 = none), so stop() can cut it off.
#[allow(dead_code)]
static VOICE_PID: AtomicU32 = AtomicU32::new(0);

/// FIX-CLASS mic-off-while-speaking (1.6.28, Joel 21 Dec 2026: "It should always be listening when it's on, even when it's
/// working or doing anything"; his Bondi test: Jarvis spoke "I only caught part of that" with the mic off and the rest of his
/// question was lost). The mic stays on while Jarvis speaks; the person talking over Jarvis stops the voice at once.
/// OWNER: speech.rs + voice_app.rs TEST: cargo test --lib echo_
pub fn stop() {
    if crate::testhook::enabled() {
        crate::testhook::log_always("speak_stopped", "person talking");
        return;
    }
    let pid = VOICE_PID.swap(0, Ordering::Relaxed);
    #[cfg(target_os = "windows")]
    if pid != 0 {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .creation_flags(0x0800_0000)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    let _ = pid;
}

/// Words the mic heard that are Jarvis's own voice coming back from the speakers (most of the heard words are in
/// what Jarvis is saying). Never true for a short command ("stop", "clear it") so the person can always cut in.
pub fn is_echo(heard: &str, spoken: &str) -> bool {
    let words = |t: &str| -> Vec<String> {
        t.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let h = words(heard);
    let s: std::collections::HashSet<String> = words(spoken).into_iter().collect();
    if h.len() < 3 || s.is_empty() {
        return false;
    }
    let inside = h.iter().filter(|w| s.contains(*w)).count();
    inside * 10 >= h.len() * 7
}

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

/// 1.6.39 voices Jarvis can switch to by one spoken command (Joel 21 Dec 2026). (name said, Piper model; "windows" = the
/// built-in Windows voice). The first is bundled; the others download once (~60-110 MB) the first time they are picked.
pub const VOICES: &[(&str, &str)] = &[
    ("Alan", "en_GB-alan-medium"),
    ("Northern", "en_GB-northern_english_male-medium"),
    ("Ryan", "en_US-ryan-high"),
    ("Joe", "en_US-joe-medium"),
    ("Cori", "en_GB-cori-high"),
    ("Jenny", "en_GB-jenny_dioco-medium"),
    ("Alba", "en_GB-alba-medium"),
    ("Windows", "windows"),
];

fn voice_file() -> Option<std::path::PathBuf> {
    std::env::var_os("USERPROFILE").map(|h| std::path::PathBuf::from(h).join(".config").join("jarvis").join("voice"))
}

/// The voice in use (index into VOICES); Alan unless another was picked.
pub fn current_voice() -> usize {
    let name = voice_file().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    VOICES.iter().position(|(n, _)| n.eq_ignore_ascii_case(name.trim())).unwrap_or(0)
}

/// What to say back when the words are a voice switch ("change your voice", "next voice", "use the Ryan voice",
/// "switch to the Windows voice", "go back to Alan's voice"), after switching; None for anything else.
pub fn voice_command(text: &str) -> Option<String> {
    let t = text.to_lowercase();
    let t = t.trim().trim_end_matches(['.', '!', '?']);
    if !t.contains("voice") {
        return None;
    }
    let verb = ["change", "switch", "swap", "use", "try", "next", "different", "another", "go back", "set"];
    if !verb.iter().any(|v| t.contains(v)) || t.split_whitespace().count() > 10 {
        return None;
    }
    let words: Vec<&str> = t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let named = VOICES.iter().position(|(n, _)| words.iter().any(|w| w.eq_ignore_ascii_case(n)));
    let about_jarvis = ["your voice", "next voice", "different voice", "another voice", "new voice"].iter().any(|p| t.contains(p));
    if named.is_none() && !about_jarvis {
        return None;
    }
    let pick = named.unwrap_or((current_voice() + 1) % VOICES.len());
    let path = voice_file()?;
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(&path, VOICES[pick].0).ok()?;
    stop();
    let others: Vec<&str> = VOICES.iter().map(|(n, _)| *n).collect();
    Some(format!(
        "This is the {} voice. Say \"change your voice\" for the next one, or name one: {}.",
        VOICES[pick].0,
        others.join(", ")
    ))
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

/// 1.6.36 (FOUNDER-RULE Joel 21 Dec 2026: "Have you given it a voice like in Jarvis from Iron Man?" ... "It was a part
/// of the things I told you to add already"): a natural British male neural voice (Piper, offline, en_GB "alan"), calm
/// butler style; never a copy of a real actor's voice. The build ships `piper-bin.zip` + `voice-gb.onnx(.json)` next to
/// jarvis.exe; the engine is unpacked once to %LOCALAPPDATA%\Jarvis\piper (the updater only carries flat files).
/// Anything missing or failing falls back to the Windows en-GB voice, line by line, so Jarvis is never silent.
#[cfg(target_os = "windows")]
fn piper_paths() -> Option<(std::path::PathBuf, std::path::PathBuf, std::path::PathBuf)> {
    let install = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let base = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Jarvis");
    let (_, id) = VOICES[current_voice()];
    if id == "windows" {
        return None;
    }
    let model = if current_voice() == 0 {
        install.join("voice-gb.onnx")
    } else {
        // Download a picked voice once: rhasspy/piper-voices <lang>/<lang_REGION>/<speaker>/<quality>/<id>.onnx(.json)
        let dir = base.join("voices");
        let _ = std::fs::create_dir_all(&dir);
        let m = dir.join(format!("{id}.onnx"));
        let parts: Vec<&str> = id.split('-').collect();
        if (!m.exists() || !dir.join(format!("{id}.onnx.json")).exists()) && parts.len() == 3 {
            use std::os::windows::process::CommandExt;
            let lang = parts[0].split('_').next().unwrap_or("en");
            let url = format!(
                "https://huggingface.co/rhasspy/piper-voices/resolve/v1.0.0/{lang}/{}/{}/{}/{id}",
                parts[0], parts[1], parts[2]
            );
            let ps = format!(
                "$ProgressPreference='SilentlyContinue'; Invoke-WebRequest -Uri '{url}.onnx.json' -OutFile '{0}.json.part'; Invoke-WebRequest -Uri '{url}.onnx' -OutFile '{0}.part'; Move-Item -Force '{0}.json.part' '{0}.json'; Move-Item -Force '{0}.part' '{0}'",
                m.display()
            );
            let _ = std::process::Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
                .creation_flags(0x0800_0000)
                .status();
        }
        m
    };
    if !model.exists() || !std::path::PathBuf::from(format!("{}.json", model.display())).exists() {
        return None;
    }
    let exe = base.join("piper").join("piper.exe");
    let out = base.join("speech");
    std::fs::create_dir_all(&out).ok()?;
    let zip_path = install.join("piper-bin.zip");
    let stamp = base.join("piper").join("from-size.txt");
    let want = std::fs::metadata(&zip_path).ok().map(|m| m.len().to_string());
    let have = std::fs::read_to_string(&stamp).ok();
    if want.is_some() && (!exe.exists() || have.as_deref() != want.as_deref()) {
        let f = std::fs::File::open(&zip_path).ok()?;
        let mut z = zip::ZipArchive::new(f).ok()?;
        z.extract(&base).ok()?;
        let _ = std::fs::write(&stamp, want.unwrap_or_default());
    }
    exe.exists().then_some((exe, model, out))
}

#[cfg(target_os = "windows")]
fn spawn_voice() -> Option<std::process::Child> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // Fallback voice: a British male Windows voice if installed (George, Ryan), else any en-GB voice, else the default.
    let script = r#"
Add-Type -AssemblyName System.Speech
$s = New-Object System.Speech.Synthesis.SpeechSynthesizer
$v = $s.GetInstalledVoices() | ForEach-Object { $_.VoiceInfo } | Where-Object { $_.Culture.Name -eq 'en-GB' }
$m = $v | Where-Object { $_.Gender -eq 'Male' } | Select-Object -First 1
if (-not $m) { $m = $v | Select-Object -First 1 }
if ($m) { $s.SelectVoice($m.Name) }
$s.Rate = 1
$p = $null
if ($env:JARVIS_PIPER_EXE -and (Test-Path $env:JARVIS_PIPER_EXE)) {
  try {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $env:JARVIS_PIPER_EXE
    $psi.Arguments = '--model "' + $env:JARVIS_PIPER_MODEL + '" --output_dir "' + $env:JARVIS_PIPER_OUT + '" --length_scale 1.0 --sentence_silence 0.15'
    $psi.WorkingDirectory = Split-Path $env:JARVIS_PIPER_EXE
    $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true
    $psi.RedirectStandardInput = $true; $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $false
    $p = [System.Diagnostics.Process]::Start($psi)
  } catch { $p = $null }
}
$player = New-Object System.Media.SoundPlayer
[Console]::Out.WriteLine('ready'); [Console]::Out.Flush()
while (($l = [Console]::In.ReadLine()) -ne $null) {
  # 1.6.37 streaming: every sentence goes to the engine at once; the first plays as soon as it is made while the
  # engine (its own process) keeps making the next ones, so speech starts after one short sentence, not the reply.
  $parts = @([regex]::Split($l, '(?<=[.!?;:])\s+') | Where-Object { $_.Trim() })
  $i = 0
  if ($p -and -not $p.HasExited) {
    try {
      foreach ($x in $parts) { $p.StandardInput.WriteLine($x) }
      $p.StandardInput.Flush()
      while ($i -lt $parts.Count) {
        $wav = $p.StandardOutput.ReadLine()
        if (-not $wav -or -not (Test-Path $wav.Trim())) { try { $p.Kill() } catch {} ; $p = $null; break }
        $player.SoundLocation = $wav.Trim(); $player.PlaySync(); Remove-Item $wav.Trim() -ErrorAction SilentlyContinue
        $i++
      }
    } catch {}
  }
  while ($i -lt $parts.Count) { try { $s.Speak($parts[$i]) } catch {} ; $i++ }
  [Console]::Out.WriteLine('done'); [Console]::Out.Flush()
}
if ($p) { try { $p.Kill() } catch {} }
"#;
    let mut cmd = std::process::Command::new("powershell");
    if let Some((exe, model, out)) = piper_paths() {
        cmd.env("JARVIS_PIPER_EXE", exe).env("JARVIS_PIPER_MODEL", model).env("JARVIS_PIPER_OUT", out);
    }
    let child = cmd
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    VOICE_PID.store(child.id(), Ordering::Relaxed);
    Some(child)
}

#[cfg(target_os = "windows")]
fn start() -> mpsc::Sender<Job> {
    let (tx, rx) = mpsc::channel::<Job>();
    std::thread::spawn(move || {
        use std::io::{BufRead, BufReader, Write};
        // 1.6.28: the voice process is started again after stop() cut it off mid-sentence.
        // 1.6.37: the voice engine is started (and its model loaded) before the first reply, and again straight after
        // the person cuts it off, so no reply waits for a cold start.
        let warm = || -> Option<(std::process::Child, std::process::ChildStdin, std::io::Lines<BufReader<std::process::ChildStdout>>)> {
            let mut c = spawn_voice()?;
            let (i, o) = (c.stdin.take()?, c.stdout.take()?);
            Some((c, i, BufReader::new(o).lines()))
        };
        let mut voice = warm();
        for (words, done) in rx {
            if voice.as_mut().is_some_and(|(c, _, _)| !matches!(c.try_wait(), Ok(None))) {
                voice = None;
            }
            if voice.is_none()
                && let Some(mut child) = spawn_voice()
                && let (Some(i), Some(o)) = (child.stdin.take(), child.stdout.take())
            {
                voice = Some((child, i, BufReader::new(o).lines()));
            }
            let line = words.replace(['\r', '\n'], " ");
            let mut ok = false;
            if let Some((_, stdin, lines)) = voice.as_mut()
                && writeln!(stdin, "{line}").and_then(|_| stdin.flush()).is_ok()
            {
                // Skip the start-up 'ready', wait for this line's 'done' (or the end, when stop() cut it off).
                for l in lines.by_ref() {
                    match l {
                        Ok(l) if l.trim() == "done" => {
                            ok = true;
                            break;
                        }
                        Ok(_) => continue,
                        Err(_) => break,
                    }
                }
            }
            if !ok && let Some((mut child, _, _)) = voice.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            let _ = done.send(());
            if voice.is_none() {
                voice = warm();
            }
        }
        if let Some((mut child, _, _)) = voice.take() {
            let _ = child.kill();
        }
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

    #[test]
    fn echo_of_own_voice_is_dropped_but_the_person_is_heard() {
        let said = "Sorry sir, I only caught part of that. What would you like to know?";
        assert!(is_echo("I only caught part of that", said));
        assert!(is_echo("what would you like to know", said));
        // Real speech over Jarvis is never echo, on any subject.
        assert!(!is_echo("So would it be warm enough at 7am tomorrow to go to the beach?", said));
        assert!(!is_echo("clear the drawing and dismiss Jarvis", "Here is the weather art, sir."));
        assert!(!is_echo("make the dragon breathe blue fire", "Here is the dragon, sir."));
        assert!(!is_echo("stop", said));
        assert!(!is_echo("anything at all", ""));
    }
}
