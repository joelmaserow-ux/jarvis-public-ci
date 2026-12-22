//! 1.6.20 (Joel 20 Dec 2026, ideas 5 and 32): Jarvis says a SHORT summary of its reply out loud in a calm
//! British voice (the voices built into Windows: no API key, no cost). FOUNDER-RULE Joel 20 Dec 2026 9:26pm:
//! "it should be a summarised update. It shouldn't be reading out paragraphs and paragraphs": at most one or
//! two short sentences are ever spoken. ~/.config/jarvis/quiet turns the voice off.
//! One PowerShell process stays open and speaks each line it is given, so only the first line pays its start-up.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};

use tokio::sync::oneshot;

/// The most words ever spoken for one reply.
pub const MAX_WORDS: usize = 30;

type Job = (String, oneshot::Sender<()>);
static SPEAKER: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
/// The voice process now speaking (0 = none), so stop() can cut it off.
#[allow(dead_code)]
static VOICE_PID: AtomicU32 = AtomicU32::new(0);
/// Goes up every time the person cuts Jarvis off; the voice thread compares it with the value it started with.
static STOP_GEN: AtomicU64 = AtomicU64::new(0);

/// FIX-CLASS mic-off-while-speaking (1.6.28, Joel 21 Dec 2026: "It should always be listening when it's on, even when it's
/// working or doing anything"; his Bondi test: Jarvis spoke "I only caught part of that" with the mic off and the rest of his
/// question was lost). The mic stays on while Jarvis speaks; the person talking over Jarvis stops the voice at once.
/// OWNER: speech.rs + voice_app.rs TEST: cargo test --lib echo_
pub fn stop() {
    if crate::testhook::enabled() {
        crate::testhook::log_always("speak_stopped", "person talking");
        return;
    }
    STOP_GEN.fetch_add(1, Ordering::SeqCst);
    crate::audio::speak_stop();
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

/// 1.6.39 voices Jarvis can switch to by one spoken command (Joel 21 Dec 2026). (name said, engine voice; "windows" = the
/// built-in Windows voice). The first is bundled; Piper voices download once (~60-110 MB) the first time they are picked.
/// 1.6.41 (FOUNDER-RULE Joel 21 Dec 2026 10:30pm: "Maybe use a good tool that has many different high-quality choice
/// voices"; 11:41pm: "it has to be pretty fast, I want you to be able to change it to Piper with one command"): Kokoro
/// voices ("kokoro:<speaker>") all come from ONE model that downloads once in the background (prefetch_kokoro), so a
/// switch is instant; "use the Piper voice" goes back to Alan (Piper, the fast default). Kokoro runs in jarvis-tts.exe.
pub const VOICES: &[(&str, &str)] = &[
    ("Alan", "en_GB-alan-medium"),
    ("George", "kokoro:bm_george"),
    ("Lewis", "kokoro:bm_lewis"),
    ("Daniel", "kokoro:bm_daniel"),
    ("Fable", "kokoro:bm_fable"),
    ("Emma", "kokoro:bf_emma"),
    ("Isabella", "kokoro:bf_isabella"),
    ("Alice", "kokoro:bf_alice"),
    ("Lily", "kokoro:bf_lily"),
    ("Michael", "kokoro:am_michael"),
    ("Adam", "kokoro:am_adam"),
    ("Eric", "kokoro:am_eric"),
    ("Liam", "kokoro:am_liam"),
    ("Onyx", "kokoro:am_onyx"),
    ("Heart", "kokoro:af_heart"),
    ("Bella", "kokoro:af_bella"),
    ("Sarah", "kokoro:af_sarah"),
    ("Nicole", "kokoro:af_nicole"),
    ("Northern", "en_GB-northern_english_male-medium"),
    ("Ryan", "en_US-ryan-high"),
    ("Joe", "en_US-joe-medium"),
    ("Cori", "en_GB-cori-high"),
    ("Jenny", "en_GB-jenny_dioco-medium"),
    ("Alba", "en_GB-alba-medium"),
    ("Windows", "windows"),
];

/// George (Kokoro), the voice used until another is picked.
pub const DEFAULT_VOICE: usize = 1;

/// Other words for a voice: "Piper" is Alan (the fast default).
fn voice_alias(w: &str) -> Option<usize> {
    if w.eq_ignore_ascii_case("piper") || w.eq_ignore_ascii_case("default") || w.eq_ignore_ascii_case("original") {
        return Some(0);
    }
    VOICES.iter().position(|(n, _)| w.eq_ignore_ascii_case(n))
}

/// Where the Kokoro model lives once downloaded (%LOCALAPPDATA%\Jarvis\kokoro\kokoro-int8-multi-lang-v1_0).
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
fn kokoro_dir() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Jarvis").join("kokoro").join("kokoro-int8-multi-lang-v1_0"))
}

#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
fn kokoro_ready() -> bool {
    kokoro_dir().is_some_and(|d| d.join("model.int8.onnx").exists() && d.join("voices.bin").exists() && d.join("espeak-ng-data").is_dir())
}

/// Download the Kokoro model once (126 MB), in the background, so every Kokoro voice is ready before it is picked.
/// Downloads to a .part file and unpacks to a temp folder that is renamed into place only when complete.
#[cfg(target_os = "windows")]
pub fn prefetch_kokoro() {
    static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if kokoro_ready() || STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        use std::os::windows::process::CommandExt;
        // FIX-CLASS background-download-slows-first-shape (1.6.43): the 126 MB download and unpack must not compete with a reply for the
        // CPU on a small PC: wait 3 minutes, then run at BELOW_NORMAL priority. (Not the cause of the 1.6.41 K2 miss: K runs never reach
        // this code, K2 there was reply-timing noise on a shared relay; see 1.6.43 notes.)
        std::thread::sleep(std::time::Duration::from_secs(180));
        let Some(dir) = kokoro_dir() else { return };
        let Some(root) = dir.parent().map(|p| p.to_path_buf()) else { return };
        let _ = std::fs::create_dir_all(&root);
        let ps = format!(
            "$ProgressPreference='SilentlyContinue'; $r='{0}'; Remove-Item -Recurse -Force \"$r\\unpack\" -ErrorAction SilentlyContinue; \
             Invoke-WebRequest -Uri 'https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/kokoro-int8-multi-lang-v1_0.tar.bz2' -OutFile \"$r\\k.part\"; \
             New-Item -ItemType Directory -Force \"$r\\unpack\" | Out-Null; tar -xjf \"$r\\k.part\" -C \"$r\\unpack\"; \
             if (Test-Path \"$r\\unpack\\kokoro-int8-multi-lang-v1_0\\model.int8.onnx\") {{ Move-Item -Force \"$r\\unpack\\kokoro-int8-multi-lang-v1_0\" \"$r\\\" }}; \
             Remove-Item -Force \"$r\\k.part\" -ErrorAction SilentlyContinue; Remove-Item -Recurse -Force \"$r\\unpack\" -ErrorAction SilentlyContinue",
            root.display()
        );
        let t = std::time::Instant::now();
        let _ = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
            .creation_flags(0x0800_4000)
            .status();
        crate::testhook::log_always("kokoro_prefetch", &format!("ready={} secs={}", kokoro_ready(), t.elapsed().as_secs()));
    });
}

#[cfg(not(target_os = "windows"))]
pub fn prefetch_kokoro() {}

fn voice_file() -> Option<std::path::PathBuf> {
    std::env::var_os("USERPROFILE").map(|h| std::path::PathBuf::from(h).join(".config").join("jarvis").join("voice"))
}

/// The voice in use (index into VOICES); Alan unless another was picked.
pub fn current_voice() -> usize {
    let name = voice_file().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    // 1.6.41 (FOUNDER-RULE Joel 21 Dec 2026 11:43pm: "Kokoro should be the default for now and if it's too slow we
    // should switch to Piper"): George (Kokoro) unless another was picked; Alan (Piper) stands in until it downloads.
    VOICES.iter().position(|(n, _)| n.eq_ignore_ascii_case(name.trim())).unwrap_or(DEFAULT_VOICE)
}

/// What a voice phrase asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoicePick {
    Named(usize),
    Next,
}

/// 1.6.44 (Joel 21 Dec 2026, idea 33 "use Piper", "use George", "switch to Ryan"): a voice NAME after use / switch to /
/// change to is enough, no word "voice" needed. Only a whole short sentence that is verb + one known voice name counts, so
/// "use Chrome", "switch to Windows" (the app) and "use the default settings" never change the voice. "Kokoro" is the
/// default voice (George); "Piper" is one command away (Alan). OWNER: speech.rs TEST: cargo test --lib voice_bare_
fn bare_voice(t: &str) -> Option<usize> {
    let words: Vec<&str> = t.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).collect();
    let mut at = 0;
    while at < words.len() && matches!(words[at], "jarvis" | "hey" | "ok" | "okay" | "please" | "can" | "could" | "you" | "just" | "now") {
        at += 1;
    }
    let rest = &words[at..];
    let after_verb = match rest {
        ["use", r @ ..] | ["try", r @ ..] | ["switch", "to", r @ ..] | ["change", "to", r @ ..] | ["swap", "to", r @ ..] | ["go", "back", "to", r @ ..] => r,
        _ => return None,
    };
    let mut r: Vec<&str> = after_verb.iter().copied().filter(|w| *w != "the").collect();
    while matches!(r.last(), Some(&"please") | Some(&"jarvis") | Some(&"voice")) {
        r.pop();
    }
    let [name] = r.as_slice() else { return None };
    let name = name.trim_end_matches("'s");
    // Words that are far more often something else on a laptop: they need the word "voice".
    if matches!(name, "windows" | "default" | "original" | "heart" | "northern") {
        return None;
    }
    if name == "kokoro" {
        return Some(DEFAULT_VOICE);
    }
    voice_alias(name)
}

/// Read a sentence for a voice switch (pure: changes nothing).
pub fn read_voice(text: &str, current: usize) -> Option<VoicePick> {
    let text = crate::voice::phrase::strip_name(text);
    let t = text.to_lowercase();
    let t = t.trim().trim_end_matches(['.', '!', '?']);
    if t.split_whitespace().count() > 10 {
        return None;
    }
    if !t.contains("voice") {
        return bare_voice(t).map(VoicePick::Named);
    }
    let verb = ["change", "switch", "swap", "use", "try", "next", "different", "another", "go back", "set"];
    if !verb.iter().any(|v| t.contains(v)) {
        return None;
    }
    let words: Vec<&str> = t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let named = words.iter().find_map(|w| voice_alias(w)).or_else(|| words.contains(&"kokoro").then_some(DEFAULT_VOICE));
    let about_jarvis = ["your voice", "next voice", "different voice", "another voice", "new voice"].iter().any(|p| t.contains(p));
    if let Some(n) = named {
        return Some(VoicePick::Named(n));
    }
    let _ = current;
    about_jarvis.then_some(VoicePick::Next)
}

/// What to say back when the words are a voice switch ("change your voice", "next voice", "use the Ryan voice",
/// "use Piper", "switch to George", "go back to Alan's voice"), after switching; None for anything else.
pub fn voice_command(text: &str) -> Option<String> {
    let pick = match read_voice(text, current_voice())? {
        VoicePick::Named(n) => n,
        VoicePick::Next => (current_voice() + 1) % VOICES.len(),
    };
    let path = voice_file()?;
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(&path, VOICES[pick].0).ok()?;
    stop();
    // 1.6.41: one short line (Joel 20 Dec: never paragraphs read out); the names are on screen via voice_names().
    if VOICES[pick].1.starts_with("kokoro:") && !kokoro_ready() {
        prefetch_kokoro();
        return Some(format!("{} is still downloading, so I'll use Alan until it's ready.", VOICES[pick].0));
    }
    Some(format!("This is {}. Say next voice, or name another.", VOICES[pick].0))
}

/// Every voice name, for the screen after a switch.
pub fn voice_names() -> String {
    VOICES.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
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

/// Split a reply into sentences (after . ! ? ; :), so the first can play while the next is made.
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
fn split_sentences(line: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut prev = ' ';
    for ch in line.chars() {
        if ch.is_whitespace() && matches!(prev, '.' | '!' | '?' | ';' | ':') {
            if !cur.trim().is_empty() {
                parts.push(cur.trim().to_owned());
            }
            cur.clear();
        } else {
            cur.push(ch);
        }
        prev = ch;
    }
    if !cur.trim().is_empty() {
        parts.push(cur.trim().to_owned());
    }
    parts
}

/// A Piper WAV (16-bit PCM, any rate; first channel) -> (samples, rate).
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
fn parse_wav(b: &[u8]) -> Option<(Vec<i16>, u32)> {
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return None;
    }
    let (mut pos, mut rate, mut channels, mut bits) = (12usize, 0u32, 1usize, 16u16);
    while pos + 8 <= b.len() {
        let id = &b[pos..pos + 4];
        let size = u32::from_le_bytes(b[pos + 4..pos + 8].try_into().ok()?) as usize;
        let body = pos + 8;
        if id == b"fmt " && body + 16 <= b.len() {
            channels = usize::from(u16::from_le_bytes(b[body + 2..body + 4].try_into().ok()?)).max(1);
            rate = u32::from_le_bytes(b[body + 4..body + 8].try_into().ok()?);
            bits = u16::from_le_bytes(b[body + 14..body + 16].try_into().ok()?);
        } else if id == b"data" {
            if bits != 16 || rate == 0 {
                return None;
            }
            let end = body.saturating_add(size).min(b.len());
            let pcm: Vec<i16> = b[body..end]
                .chunks_exact(2 * channels)
                .map(|f| i16::from_le_bytes([f[0], f[1]]))
                .collect();
            return Some((pcm, rate));
        }
        pos = body.saturating_add(size).saturating_add(size & 1);
    }
    None
}

/// Linear resample to the 24 kHz the audio output takes.
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
fn to_24k(pcm: &[i16], rate: u32) -> Vec<i16> {
    if rate == 24_000 || pcm.is_empty() {
        return pcm.to_vec();
    }
    let n = (pcm.len() as u64 * 24_000 / u64::from(rate)) as usize;
    (0..n)
        .map(|i| {
            let x = i as f64 * f64::from(rate) / 24_000.0;
            let j = x as usize;
            let f = x - j as f64;
            let a = f64::from(pcm[j.min(pcm.len() - 1)]);
            let b = f64::from(pcm[(j + 1).min(pcm.len() - 1)]);
            (a + (b - a) * f) as i16
        })
        .collect()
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
    // A Kokoro voice not yet downloaded: Alan (Piper) speaks until it is ready.
    let piper_voice = if id.starts_with("kokoro:") { 0 } else { current_voice() };
    let id = VOICES[piper_voice].1;
    let model = if piper_voice == 0 {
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
    // 1.6.38: Piper is played from Rust (see PiperVoice) so the echo canceller knows what Jarvis is saying; this
    // PowerShell voice is only the fallback and is started without the Piper engine.
    let mut cmd = std::process::Command::new("powershell");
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

/// 1.6.38 FIX-CLASS own-voice-heard-as-the-person (Joel 21 Dec 2026 10:58pm: "It has to be able to differentiate its
/// own voice from my voice"): the Piper engine runs as its own process, but the sound it makes is played from Rust
/// (audio::speak_pcm), so the echo canceller gets exactly what the speakers play.
/// OWNER: speech.rs + audio/aec.rs TEST: cargo test --lib aec_
#[cfg(target_os = "windows")]
struct PiperVoice {
    /// Which of VOICES this engine was started with.
    voice: usize,
    /// Lines this engine has already spoken (the first one also waits for the model to load, so it is not timed).
    served: u32,
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    out: std::io::Lines<std::io::BufReader<std::process::ChildStdout>>,
}

#[cfg(target_os = "windows")]
enum Spoke {
    All,
    Cut,
    /// The engine or the speaker failed after this many sentences; the Windows voice says the rest.
    Broke(usize),
}

#[cfg(target_os = "windows")]
fn spawn_piper() -> Option<PiperVoice> {
    use std::os::windows::process::CommandExt;
    let voice = current_voice();
    let (exe, model, out) = piper_paths()?;
    if let Some(k) = spawn_kokoro(voice, &out) {
        return Some(k);
    }
    // Alan stands in while a picked Kokoro voice downloads: tagged so the next reply tries Kokoro again.
    let voice = if VOICES[voice].1.starts_with("kokoro:") && !kokoro_ready() { usize::MAX } else { voice };
    // Leftover sentences from a cut-off or a crash.
    if let Ok(dir) = std::fs::read_dir(&out) {
        for f in dir.flatten() {
            if f.path().extension().is_some_and(|e| e == "wav") {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }
    let mut child = std::process::Command::new(&exe)
        .arg("--model")
        .arg(&model)
        .arg("--output_dir")
        .arg(&out)
        .args(["--length_scale", "1.0", "--sentence_silence", "0.15"])
        .current_dir(exe.parent()?)
        .creation_flags(0x0800_0000)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let stdin = child.stdin.take()?;
    let out = std::io::BufRead::lines(std::io::BufReader::new(child.stdout.take()?));
    Some(PiperVoice { voice, served: 0, child, stdin, out })
}

/// Set when Kokoro was too slow and Jarvis moved itself to Piper; the speaker says so once.
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
static SLOW_SWITCHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
static SLOW_RUN: AtomicU32 = AtomicU32::new(0);
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
static KOKORO_FAILS: AtomicU32 = AtomicU32::new(0);

/// A Kokoro first sentence over 2 s, twice in a row, is too slow (Joel 21 Dec 11:41pm: "it has to be pretty fast").
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
fn kokoro_too_slow(first_ms: u64) -> bool {
    if first_ms <= 2000 {
        SLOW_RUN.store(0, Ordering::SeqCst);
        return false;
    }
    SLOW_RUN.fetch_add(1, Ordering::SeqCst) + 1 >= 2
}

/// 1.6.41: a Kokoro voice runs in jarvis-tts.exe (next to jarvis.exe; same pipe protocol as piper.exe: one line of
/// text in, one WAV path out). None (then Piper speaks) when the voice is not Kokoro, the model is still downloading,
/// or the helper is missing. OWNER: speech.rs TEST: cargo test --lib voice_
#[cfg(target_os = "windows")]
fn spawn_kokoro(voice: usize, out: &std::path::Path) -> Option<PiperVoice> {
    use std::os::windows::process::CommandExt;
    let speaker = VOICES[voice].1.strip_prefix("kokoro:")?;
    if !kokoro_ready() {
        prefetch_kokoro();
        return None;
    }
    let exe = std::env::current_exe().ok()?.parent()?.join("jarvis-tts.exe");
    if !exe.exists() {
        return None;
    }
    let mut child = std::process::Command::new(&exe)
        .arg("--kokoro")
        .arg(kokoro_dir()?)
        .args(["--speaker", speaker])
        .arg("--output_dir")
        .arg(out)
        .current_dir(exe.parent()?)
        .creation_flags(0x0800_0000)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let stdin = child.stdin.take()?;
    let lines = std::io::BufRead::lines(std::io::BufReader::new(child.stdout.take()?));
    Some(PiperVoice { voice, served: 0, child, stdin, out: lines })
}

#[cfg(target_os = "windows")]
fn speak_with_piper(p: &mut PiperVoice, parts: &[String], cut_gen: u64) -> Spoke {
    use std::io::Write;
    for x in parts {
        if writeln!(p.stdin, "{x}").is_err() {
            return Spoke::Broke(0);
        }
    }
    if p.stdin.flush().is_err() {
        return Spoke::Broke(0);
    }
    let cut = || STOP_GEN.load(Ordering::SeqCst) != cut_gen;
    let asked = std::time::Instant::now();
    for i in 0..parts.len() {
        if cut() {
            return Spoke::Cut;
        }
        let Some(Ok(path)) = p.out.next() else { return Spoke::Broke(i) };
        if i == 0 {
            let waited = asked.elapsed().as_millis() as u64;
            crate::testhook::log_always("voice_first_ms", &format!("{} {waited}", VOICES.get(p.voice).map_or("?", |v| v.0)));
            if p.served > 0 && VOICES.get(p.voice).is_some_and(|v| v.1.starts_with("kokoro:")) && kokoro_too_slow(waited) {
                // Two slow first sentences in a row: Piper from the next reply on, and Jarvis says so once.
                if let Some(f) = voice_file() {
                    let _ = std::fs::write(f, "Alan");
                }
                SLOW_SWITCHED.store(true, Ordering::SeqCst);
            }
            p.served += 1;
        }
        let path = std::path::PathBuf::from(path.trim());
        let bytes = std::fs::read(&path);
        let _ = std::fs::remove_file(&path);
        let Some((pcm, rate)) = bytes.ok().and_then(|b| parse_wav(&b)) else { return Spoke::Broke(i) };
        if crate::audio::speak_pcm(&to_24k(&pcm, rate), &cut).is_err() {
            return Spoke::Broke(i);
        }
        if cut() {
            return Spoke::Cut;
        }
    }
    Spoke::All
}

#[cfg(target_os = "windows")]
fn start() -> mpsc::Sender<Job> {
    let (tx, rx) = mpsc::channel::<Job>();
    std::thread::spawn(move || {
        use std::io::{BufRead, BufReader, Write};
        // The Windows-voice fallback (a PowerShell process), started only when it is needed.
        let warm = || -> Option<(std::process::Child, std::process::ChildStdin, std::io::Lines<BufReader<std::process::ChildStdout>>)> {
            let mut c = spawn_voice()?;
            let (i, o) = (c.stdin.take()?, c.stdout.take()?);
            Some((c, i, BufReader::new(o).lines()))
        };
        let mut voice = None;
        // 1.6.37: the engine (and its model) is started before the first reply and again straight after a cut-off.
        // 1.6.41: the Kokoro voices download once in the background (126 MB), so a later switch is instant.
        prefetch_kokoro();
        let mut piper = spawn_piper();
        if piper.is_none() {
            voice = warm();
        }
        for (words, done) in rx {
            if voice.as_mut().is_some_and(|(c, _, _)| !matches!(c.try_wait(), Ok(None))) {
                voice = None;
            }
            // A new voice was picked ("change your voice"): the engine is started again with that voice's model.
            if piper.as_ref().is_some_and(|p| p.voice != current_voice()) {
                if let Some(mut old) = piper.take() {
                    let _ = old.child.kill();
                    let _ = old.child.wait();
                }
            }
            let line = words.replace(['\r', '\n'], " ");
            let parts = split_sentences(&line);
            let cut_gen = STOP_GEN.load(Ordering::SeqCst);
            let mut from = 0;
            if piper.is_none() {
                piper = spawn_piper();
            }
            if let Some(p) = piper.as_mut() {
                match speak_with_piper(p, &parts, cut_gen) {
                    Spoke::All => {
                        from = parts.len();
                        KOKORO_FAILS.store(0, Ordering::SeqCst);
                    }
                    Spoke::Cut => {
                        from = parts.len();
                        if let Some(mut dead) = piper.take() {
                            let _ = dead.child.kill();
                            let _ = dead.child.wait();
                        }
                    }
                    Spoke::Broke(i) => {
                        from = i;
                        // 1.6.41: a Kokoro helper that fails twice in a row hands over to Piper (Alan), never silence.
                        if piper.as_ref().is_some_and(|d| VOICES.get(d.voice).is_some_and(|v| v.1.starts_with("kokoro:")))
                            && KOKORO_FAILS.fetch_add(1, Ordering::SeqCst) + 1 >= 2
                        {
                            if let Some(f) = voice_file() {
                                let _ = std::fs::write(f, "Alan");
                            }
                            KOKORO_FAILS.store(0, Ordering::SeqCst);
                            SLOW_SWITCHED.store(true, Ordering::SeqCst);
                        }
                        if let Some(mut dead) = piper.take() {
                            let _ = dead.child.kill();
                            let _ = dead.child.wait();
                        }
                    }
                }
            }
            if SLOW_SWITCHED.swap(false, Ordering::SeqCst) {
                crate::testhook::log_always("voice_switch", "kokoro too slow, Piper now");
                let _ = say("The Kokoro voice was too slow or failed on this laptop, so I've switched to the Piper voice.".to_owned());
            }
            if from < parts.len() {
                let rest = parts[from..].join(" ");
                if voice.is_none() {
                    voice = warm();
                }
                let mut ok = false;
                if let Some((_, stdin, lines)) = voice.as_mut()
                    && writeln!(stdin, "{rest}").and_then(|_| stdin.flush()).is_ok()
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
            }
            let _ = done.send(());
            if piper.is_none() {
                piper = spawn_piper();
            }
        }
        if let Some(mut p) = piper.take() {
            let _ = p.child.kill();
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

    #[test]
    fn voice_switch_one_command_kokoro_default_piper_by_name() {
        // 1.6.41: Kokoro George is the default; "use the Piper voice" goes back to Alan; the reply is one short line.
        let home = std::env::temp_dir().join(format!("jarvis-voice-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        unsafe { std::env::set_var("USERPROFILE", &home) };
        assert_eq!(VOICES[current_voice()].0, "George");
        assert!(VOICES[current_voice()].1.starts_with("kokoro:"));
        assert_eq!(voice_alias("piper"), Some(0));
        assert_eq!(voice_alias("Lily"), VOICES.iter().position(|v| v.0 == "Lily"));
        let r = voice_command("use the Piper voice").expect("switch");
        assert_eq!(VOICES[current_voice()].0, "Alan");
        assert!(r.split_whitespace().count() <= 12, "{r}");
        voice_command("switch to the Emma voice").expect("switch");
        assert_eq!(VOICES[current_voice()].0, "Emma");
        assert!(voice_command("what's the weather").is_none());
        assert!(voice_command("I like your voice").is_none());
        assert_eq!(VOICES.iter().filter(|v| v.1.starts_with("kokoro:")).count(), 17);
        assert!(voice_names().contains("George") && voice_names().contains("Windows"));
        let _ = std::fs::remove_dir_all(&home);
    }


    #[test]
    fn voice_bare_name_after_use_or_switch_changes_the_voice() {
        let name = |t: &str| match read_voice(t, 1) {
            Some(VoicePick::Named(n)) => Some(VOICES[n].0),
            _ => None,
        };
        assert_eq!(name("Jarvis, use Piper."), Some("Alan"));
        assert_eq!(name("use Piper"), Some("Alan"));
        assert_eq!(name("Use George"), Some("George"));
        assert_eq!(name("switch to Ryan"), Some("Ryan"));
        assert_eq!(name("please change to Emma"), Some("Emma"));
        assert_eq!(name("use the Lily voice"), Some("Lily"));
        assert_eq!(name("use Kokoro"), Some("George"));
        assert_eq!(name("go back to Alan"), Some("Alan"));
        // Not voices: apps, ordinary words, longer sentences.
        for t in ["use Chrome", "switch to Chrome", "switch to Windows", "use the default settings", "use Excel for this", "switch to Discord",
                  "use Piper to read the file out and then email it to Jon", "open Ryan", "use my calendar", "use heart", "switch to the other tab"] {
            assert_eq!(read_voice(t, 1), None, "{t}");
        }
        assert_eq!(read_voice("next voice", 1), Some(VoicePick::Next));
        assert_eq!(read_voice("change your voice", 1), Some(VoicePick::Next));
        assert_eq!(read_voice("use the Windows voice", 1).map(|p| matches!(p, VoicePick::Named(n) if VOICES[n].0 == "Windows")), Some(true));
        assert!(read_voice("I like your voice", 1).is_none());
        // The confirmation line is short (suite K22: 12 words or fewer).
        for (n, _) in VOICES.iter().enumerate() {
            let line = format!("This is {}. Say next voice, or name another.", VOICES[n].0);
            assert!(line.split_whitespace().count() <= 12);
        }
    }

    #[test]
    fn voice_kokoro_too_slow_only_after_two_slow_in_a_row() {
        SLOW_RUN.store(0, Ordering::SeqCst);
        assert!(!kokoro_too_slow(2500));
        assert!(!kokoro_too_slow(800));
        assert!(!kokoro_too_slow(2500));
        assert!(kokoro_too_slow(3100));
        SLOW_RUN.store(0, Ordering::SeqCst);
    }
    use super::*;

    #[test]
    fn aec_playback_helpers_split_parse_and_resample() {
        assert_eq!(
            split_sentences("Done, sir. I opened Gmail; it is ready: go ahead."),
            vec!["Done, sir.", "I opened Gmail;", "it is ready:", "go ahead."]
        );
        assert_eq!(split_sentences("  "), Vec::<String>::new());
        // A 22.05 kHz mono WAV of 2205 samples becomes 2400 samples at 24 kHz.
        let mut w = Vec::new();
        w.extend_from_slice(b"RIFF\0\0\0\0WAVEfmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&22_050u32.to_le_bytes());
        w.extend_from_slice(&44_100u32.to_le_bytes());
        w.extend_from_slice(&2u16.to_le_bytes());
        w.extend_from_slice(&16u16.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&(2205u32 * 2).to_le_bytes());
        for i in 0..2205i16 {
            w.extend_from_slice(&(i * 10).to_le_bytes());
        }
        let (pcm, rate) = parse_wav(&w).unwrap();
        assert_eq!((pcm.len(), rate), (2205, 22_050));
        assert_eq!(to_24k(&pcm, rate).len(), 2400);
        assert!(parse_wav(b"nope").is_none());
    }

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
