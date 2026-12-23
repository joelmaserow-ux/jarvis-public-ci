//! 1.6.20 (Joel 20 Dec 2026, ideas 5 and 32): Jarvis says a SHORT summary of its reply out loud in a calm
//! British voice (the voices built into Windows: no API key, no cost). FOUNDER-RULE Joel 20 Dec 2026 9:26pm:
//! "it should be a summarised update. It shouldn't be reading out paragraphs and paragraphs": at most one or
//! two short sentences are ever spoken. ~/.config/jarvis/quiet turns the voice off.
//! One PowerShell process stays open and speaks each line it is given, so only the first line pays its start-up.

#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
#[path = "../tts/src/words.rs"]
mod spoken_words;

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};

use tokio::sync::oneshot;

/// The most words ever spoken for one reply.
pub const MAX_WORDS: usize = 30;

type Job = (String, u64, oneshot::Sender<()>);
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
    line_ends(None);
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
            .spawn(); // 1.6.46: never waited for: his 22 Dec record shows the whole app frozen 3.6 to 10 s here, readings piling up
    }
    let _ = pid;
}

/// 1.6.46 FIX-CLASS own-voice-answered (Joel 22 Dec 2026: "Maybe it listened to itself"). His record: "I'll do that in about 14
/// hours, sir" (a line said outside the reply path, so never remembered) was heard back and answered; a misheard scrap of
/// Jarvis's own sentence ("More of the ring") stopped the voice and started a task. Every line said by ANY path is remembered
/// here, with whether it is still playing, so what the mic hears is compared with all of it.
/// OWNER: speech.rs TEST: cargo test --lib echo_
static SAID: Mutex<Vec<(String, std::time::Instant)>> = Mutex::new(Vec::new());
/// Lines being said or waiting to be said (by number); a cut-off empties it at once.
static LIVE: Mutex<Vec<u64>> = Mutex::new(Vec::new());
static LAST_END: Mutex<Option<std::time::Instant>> = Mutex::new(None);

fn note_said(words: &str) {
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    said.push((words.to_owned(), std::time::Instant::now()));
    let over = said.len().saturating_sub(4);
    said.drain(..over);
}

fn line_starts() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::SeqCst);
    LIVE.lock().unwrap_or_else(|e| e.into_inner()).push(id);
    crate::voice::interim::SPEAKING.store(true, Ordering::Relaxed);
    id
}

/// A line is over (`Some`), or everything was cut off (`None`).
fn line_ends(id: Option<u64>) {
    let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let before = live.len();
    live.retain(|l| id.is_some_and(|id| *l != id));
    if live.len() < before {
        *LAST_END.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
    }
    crate::voice::interim::SPEAKING.store(!live.is_empty(), Ordering::Relaxed);
}

/// Jarvis's voice is playing (or about to).
pub fn speaking_now() -> bool {
    !LIVE.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
}

/// These words are Jarvis's own voice heard back. While it speaks and for 1.5 s after, most of the words matching is enough; for
/// 12 s after (a slow laptop reads late) only a near-copy counts, so repeating a few of its words in a new question is heard.
pub fn own_voice(heard: &str) -> bool {
    let ago = LAST_END.lock().unwrap_or_else(|e| e.into_inner()).map(|t| t.elapsed().as_millis());
    let near = speaking_now() || ago.is_some_and(|ms| ms < 1_500);
    let late = ago.is_some_and(|ms| ms < 12_000);
    if !near && !late {
        return false;
    }
    let playing = speaking_now();
    let said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    said.iter().filter(|(_, at)| at.elapsed().as_secs() < 60).any(|(line, _)| if near { echo_of(heard, line, playing) } else { is_copy(heard, line) })
}

/// Just after Jarvis asks something ("Which one, Bondi or Manly?"), one or two of its own words back are the answer
/// ("Bondi"), not an echo. While the line is still playing, and after anything that asked nothing, the echo rule holds.
fn echo_of(heard: &str, line: &str, playing: bool) -> bool {
    if !playing && line.contains('?') && echo_words(heard).len() < 3 {
        return false;
    }
    is_echo(heard, line)
}

fn echo_words(t: &str) -> Vec<String> {
    let t = t.to_lowercase().replace("a.m.", "am").replace("p.m.", "pm").replace(" a.m", " am").replace(" p.m", " pm");
    let mut out: Vec<String> = Vec::new();
    for w in t.split(|c: char| !c.is_alphanumeric() && c != '\'').map(|w| w.replace('\'', "")).filter(|w| !w.is_empty()) {
        // "7 am" and "7am" are the same word
        if (w == "am" || w == "pm") && out.last().is_some_and(|l| l.chars().all(|c| c.is_ascii_digit())) {
            out.last_mut().unwrap().push_str(&w);
        } else {
            out.push(w);
        }
    }
    out
}

/// The same word, allowing for a misheard letter or two in longer words ("coogie", "coogee").
fn same_word(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if a.chars().chain(b.chars()).any(|c| c.is_ascii_digit()) {
        return false;
    }
    let n = a.chars().count().min(b.chars().count());
    n >= 4 && crate::correct::edit_distance(a, b) <= if n >= 7 { 2 } else { 1 }
}

/// How many heard words come in the same order in the line said (longest common run of words, gaps allowed).
fn in_order(h: &[String], s: &[String]) -> usize {
    let mut row = vec![0usize; s.len() + 1];
    for w in h {
        let mut diag = 0;
        for j in 1..=s.len() {
            let up = row[j];
            row[j] = if same_word(w, &s[j - 1]) { diag + 1 } else { up.max(row[j - 1]) };
            diag = up;
        }
    }
    row[s.len()]
}

/// Words that always mean the person, however short: never taken for an echo.
fn cuts_in(h: &[String]) -> bool {
    h.first().is_some_and(|w| ["stop", "wait", "no", "cancel", "pause", "quiet", "jarvis", "dismiss", "clear", "actually"].contains(&w.as_str()))
}

/// Words the mic heard that are Jarvis's own voice coming back from the speakers: at least 60% of them come in the same
/// order in what it said. Never true for "stop" and the like, so the person can always cut in.
pub fn is_echo(heard: &str, spoken: &str) -> bool {
    let (h, s) = (echo_words(heard), echo_words(spoken));
    if h.is_empty() || s.is_empty() || cuts_in(&h) {
        return false;
    }
    let same = in_order(&h, &s);
    if h.len() < 3 { same == h.len() } else { same * 10 >= h.len() * 6 }
}

/// A near-copy (5 words or more, 85% in order): Jarvis's own sentence read late.
fn is_copy(heard: &str, spoken: &str) -> bool {
    let (h, s) = (echo_words(heard), echo_words(spoken));
    h.len() >= 5 && !cuts_in(&h) && in_order(&h, &s) * 100 >= h.len() * 85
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
    ("Oscar", "super:6"),
    ("Felix", "super:7"),
    ("Henry", "super:9"),
    ("Theo", "super:8"),
    ("Grace", "super:3"),
    ("Butler", "en_GB-alan-medium+butler"),
    ("Windows", "windows"),
];

/// The voice used until another is picked. FOUNDER-RULE Joel 21 Dec 2026 11:43pm: "Kokoro should be the default for now and if
/// it's too slow we should switch to Piper". 1.6.46: measured 22 Dec side by side, processor seconds per second of speech:
/// Kokoro 2.45, Supertonic about 0.55, Piper 0.14; Kokoro cannot keep up with itself, so it stutters.
/// FOUNDER-RULE Joel 22 Dec 2026: "I like  the Oscar voice" (his pick from the 22 Dec samples). Alan stands in until it is downloaded.
pub const DEFAULT_VOICE: usize = 24;
/// George: what "use Kokoro" means.
const KOKORO_VOICE: usize = 1;

/// Other words for a voice: "Piper" is Alan (the fast default).
fn voice_alias(w: &str) -> Option<usize> {
    if w.eq_ignore_ascii_case("piper") || w.eq_ignore_ascii_case("original") {
        return Some(0);
    }
    if w.eq_ignore_ascii_case("default") {
        return Some(DEFAULT_VOICE);
    }
    VOICES.iter().position(|(n, _)| w.eq_ignore_ascii_case(n))
}

/// A downloaded voice model run by jarvis-tts.exe: (folder and archive name, a file that proves it is whole, helper option).
type Pack = (&'static str, &'static str, &'static str);
const KOKORO: Pack = ("kokoro-int8-multi-lang-v1_0", "voices.bin", "--kokoro");
const SUPERTONIC: Pack = ("sherpa-onnx-supertonic-3-tts-int8-2026-05-11", "voice.bin", "--supertonic");

/// 1.6.46: the quick speech reader (Parakeet), downloaded the same way.
const READER: Pack = ("sherpa-onnx-nemo-parakeet-unified-en-0.6b-int8-non-streaming", "encoder.int8.onnx", "--listen");

/// The reader's folder once it is whole (JARVIS_READER_DIR in tests).
pub fn reader_dir() -> Option<std::path::PathBuf> {
    let dir = std::env::var_os("JARVIS_READER_DIR").map(std::path::PathBuf::from).or_else(|| pack_dir(READER))?;
    [READER.1, "decoder.int8.onnx", "joiner.int8.onnx", "tokens.txt"].iter().all(|f| dir.join(f).is_file()).then_some(dir)
}

/// Fetch it in the background at start-up. It needs about 0.8 GB of memory, so a PC with under 7 GB keeps whisper tiny.
pub fn prefetch_reader() {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if unsafe { GlobalMemoryStatusEx(&mut m) } != 0 && m.ullTotalPhys < 7_000_000_000 {
            crate::testhook::log_always("asr_backend", "under 7 GB of memory: whisper tiny stays the quick reader");
            return;
        }
    }
    if reader_dir().is_none() && !crate::testhook::enabled() {
        prefetch(READER, true);
    }
}

/// 1.6.55 (Joel 23 Dec 2026 asked for the film's sound): our own calm butler style on the stock British voice that ships
/// with Jarvis: a little slower, with a light electronic polish. Never a copy of the film actor's voice. Oscar stays the
/// default. OWNER: speech.rs TEST: cargo test --lib voice_butler_
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
fn is_butler(voice: usize) -> bool {
    VOICES.get(voice).is_some_and(|v| v.1.ends_with("+butler"))
}

/// The polish on 24 kHz speech: rumble out, a little more clarity, and a quiet, slowly moving double plus one short
/// reflection. It is as loud as what came in, never clips, and adds 40 ms at the end.
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
fn butler_polish(pcm: &[i16]) -> Vec<i16> {
    use std::f32::consts::PI;
    const RATE: f32 = 24_000.0;
    let peak = |x: f32, y: f32| x.max(y.abs());
    let loud = pcm.iter().fold(0f32, |m, s| peak(m, f32::from(*s)));
    if loud == 0.0 {
        return pcm.to_vec();
    }
    // One biquad (RBJ cookbook), run over the whole sentence.
    let biquad = |x: &[f32], b: [f32; 3], a: [f32; 3]| -> Vec<f32> {
        let (mut x1, mut x2, mut y1, mut y2) = (0f32, 0f32, 0f32, 0f32);
        x.iter()
            .map(|&v| {
                let y = (b[0] * v + b[1] * x1 + b[2] * x2 - a[1] * y1 - a[2] * y2) / a[0];
                (x2, x1, y2, y1) = (x1, v, y1, y);
                y
            })
            .collect()
    };
    let mut x: Vec<f32> = pcm.iter().map(|s| f32::from(*s)).collect();
    x.resize(pcm.len() + 960, 0.0);
    let (w, q) = (2.0 * PI * 85.0 / RATE, 0.707);
    let (c, al) = (w.cos(), w.sin() / (2.0 * q));
    let x = biquad(&x, [(1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0], [1.0 + al, -2.0 * c, 1.0 - al]);
    let (w, q, g) = (2.0 * PI * 3000.0 / RATE, 0.9, 10f32.powf(3.0 / 40.0));
    let (c, al) = (w.cos(), w.sin() / (2.0 * q));
    let x = biquad(&x, [1.0 + al * g, -2.0 * c, 1.0 - al * g], [1.0 + al / g, -2.0 * c, 1.0 - al / g]);
    let at = |t: f32| -> f32 {
        if t < 0.0 {
            return 0.0;
        }
        let (j, f) = (t as usize, t.fract());
        let (a, b) = (x[j.min(x.len() - 1)], x[(j + 1).min(x.len() - 1)]);
        a + (b - a) * f
    };
    let y: Vec<f32> = (0..x.len())
        .map(|i| {
            let t = i as f32;
            let sway = 0.011 + 0.0012 * (2.0 * PI * 0.45 * t / RATE).sin();
            x[i] + 0.24 * at(t - sway * RATE) + 0.10 * at(t - 0.027 * RATE)
        })
        .collect();
    let gain = loud / y.iter().fold(1f32, |m, v| peak(m, *v));
    y.iter().map(|v| (v * gain) as i16).collect()
}

/// The model pack and speaker a voice needs; None for Piper and Windows voices.
fn pack_of(voice: usize) -> Option<(Pack, &'static str)> {
    let id = VOICES.get(voice)?.1;
    id.strip_prefix("kokoro:").map(|s| (KOKORO, s)).or_else(|| id.strip_prefix("super:").map(|s| (SUPERTONIC, s)))
}

/// %LOCALAPPDATA%\Jarvis\kokoro\<pack> (the folder name is kept from 1.6.41 so nothing is downloaded twice).
fn pack_dir(pack: Pack) -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Jarvis").join("kokoro").join(pack.0))
}

fn pack_ready(pack: Pack) -> bool {
    pack_dir(pack).is_some_and(|d| d.join(pack.1).exists() && ["model.int8.onnx", "vocoder.int8.onnx", "joiner.int8.onnx"].iter().any(|f| d.join(f).exists()))
}

/// Download a voice model once, in the background, unpacked to a temp folder that is renamed into place only when complete.
/// `wait`: at start-up (3 minutes later, so it never competes with a first reply); picked by name = at once.
#[cfg(target_os = "windows")]
fn prefetch(pack: Pack, wait: bool) {
    static STARTED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    if pack_ready(pack) {
        return;
    }
    let key = pack.0;
    {
        let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
        if started.contains(&key) {
            return;
        }
        started.push(key);
    }
    std::thread::spawn(move || {
        use std::os::windows::process::CommandExt;
        if wait {
            // FIX-CLASS background-download-slows-first-shape (1.6.43)
            std::thread::sleep(std::time::Duration::from_secs(180));
        }
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        if pack_ready(pack) {
            return;
        }
        let Some(root) = pack_dir(pack).and_then(|d| d.parent().map(|p| p.to_path_buf())) else { return };
        let _ = std::fs::create_dir_all(&root);
        let ps = format!(
            "$ProgressPreference='SilentlyContinue'; $r='{0}'; $n='{1}'; Remove-Item -Recurse -Force \"$r\\unpack\" -ErrorAction SilentlyContinue; \
             Invoke-WebRequest -Uri \"https://github.com/k2-fsa/sherpa-onnx/releases/download/{3}/$n.tar.bz2\" -OutFile \"$r\\k.part\"; \
             New-Item -ItemType Directory -Force \"$r\\unpack\" | Out-Null; tar -xjf \"$r\\k.part\" -C \"$r\\unpack\"; \
             if ($LASTEXITCODE -eq 0 -and (Test-Path \"$r\\unpack\\$n\\{2}\")) {{ Move-Item -Force \"$r\\unpack\\$n\" \"$r\\\" }}; \
             Remove-Item -Force \"$r\\k.part\" -ErrorAction SilentlyContinue; Remove-Item -Recurse -Force \"$r\\unpack\" -ErrorAction SilentlyContinue",
            root.display(), pack.0, pack.1, if pack == READER { "asr-models" } else { "tts-models" }
        );
        let t = std::time::Instant::now();
        let _ = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
            .creation_flags(0x0800_4000)
            .status();
        crate::testhook::log_always("voice_prefetch", &format!("{} ready={} secs={}", pack.0, pack_ready(pack), t.elapsed().as_secs()));
        if !pack_ready(pack) {
            STARTED.lock().unwrap_or_else(|e| e.into_inner()).retain(|k| *k != key);
        }
    });
}

#[cfg(not(target_os = "windows"))]
fn prefetch(_: Pack, _: bool) {}

fn voice_file() -> Option<std::path::PathBuf> {
    std::env::var_os("USERPROFILE").map(|h| std::path::PathBuf::from(h).join(".config").join("jarvis").join("voice"))
}

/// The voice in use (index into VOICES); Alan unless another was picked.
pub fn current_voice() -> usize {
    let name = voice_file().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    VOICES.iter().position(|(n, _)| n.eq_ignore_ascii_case(name.trim())).unwrap_or(DEFAULT_VOICE)
}

/// 1.6.47: a voice saved by an older version (picked while trying them, or written by the too-slow fallback) would hide the
/// new default, so it is replaced once; the "voice-default" file remembers that, and any later pick stays.
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
fn adopt_default_voice() {
    let Some(path) = voice_file() else { return };
    let Some(dir) = path.parent() else { return };
    let (marker, name) = (dir.join("voice-default"), VOICES[DEFAULT_VOICE].0);
    if std::fs::read_to_string(&marker).is_ok_and(|m| m.trim() == name) {
        return;
    }
    let _ = std::fs::create_dir_all(dir);
    if crate::settings::write_whole(&path, name).is_ok() {
        let _ = crate::settings::write_whole(&marker, name);
    }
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
        return Some(KOKORO_VOICE);
    }
    voice_alias(name)
}

/// The voice named right beside the word "voice" ("the Ryan voice", "Alan's voice", "voice to Emma"): a first name
/// elsewhere in the sentence ("set up a voice call with Sarah") is not a pick.
fn named_voice(t: &str) -> Option<usize> {
    let words: Vec<&str> = t
        .split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '\u{2019}')
        .map(|w| w.trim_end_matches("'s").trim_end_matches("\u{2019}s"))
        .filter(|w| !w.is_empty())
        .collect();
    let voice = |w: &str| voice_alias(w).or_else(|| (w == "kokoro").then_some(KOKORO_VOICE));
    // "try Windows voice typing" is about voice typing: after "<name> voice" only these may follow.
    let ends = |w: Option<&&str>| w.is_none_or(|w| ["please", "jarvis", "now", "instead", "again", "for", "from", "thanks"].contains(w));
    words.iter().enumerate().filter(|(_, w)| **w == "voice").find_map(|(i, _)| {
        if i > 0 && ends(words.get(i + 1)) && let Some(n) = voice(words[i - 1]) {
            return Some(n);
        }
        let mut after = i + 1;
        let to = words.get(after) == Some(&"to");
        if to {
            after += 1;
            if words.get(after) == Some(&"the") {
                after += 1;
            }
        }
        let name = words.get(after)?;
        voice(name).filter(|_| to || ends(words.get(after + 1)))
    })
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
    let named = named_voice(t);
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
    crate::settings::write_whole(&path, VOICES[pick].0).ok()?;
    stop();
    // 1.6.41: one short line (Joel 20 Dec: never paragraphs read out); the names are on screen via voice_names().
    if let Some((pack, _)) = pack_of(pick)
        && !pack_ready(pack)
    {
        prefetch(pack, false);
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
        if matches!(ch, '.' | '!' | '?') && ends_sentence(&out, &plain[i + ch.len_utf8()..]) {
            sentences += 1;
            if sentences == 2 || out.split_whitespace().count() >= MAX_WORDS / 2 {
                break;
            }
        }
    }
    let words: Vec<&str> = out.split_whitespace().collect();
    if words.len() <= MAX_WORDS {
        return Some(words.join(" "));
    }
    let said = words[..MAX_WORDS].join(" ");
    // Too long: end at the last pause inside the limit (not one so early that almost nothing is left).
    let pause = said
        .char_indices()
        .filter(|&(i, c)| {
            let rest = &said[i + c.len_utf8()..];
            (matches!(c, ',' | ';' | ':') && rest.starts_with(' ')) || (matches!(c, '.' | '!' | '?') && ends_sentence(&said[..=i], rest))
        })
        .map(|(i, _)| i)
        .filter(|&i| said[..i].split_whitespace().count() >= 5)
        .last();
    let cut = pause.map_or(said.as_str(), |i| &said[..i]);
    Some(format!("{}.", cut.trim_end_matches(['.', ',', ';', ':', '!', '?'])))
}

/// `upto` ends in . ! or ?: is that the end of a sentence, given what follows? Not in "3 p.m. on", "Dr. Smith" or "approx. 5".
fn ends_sentence(upto: &str, rest: &str) -> bool {
    const SHORT: &[&str] = &["dr", "mr", "mrs", "ms", "prof", "st", "mt", "vs", "approx", "e.g", "i.e"];
    let word = upto.split_whitespace().last().unwrap_or("").trim_end_matches('.').trim_start_matches('(').to_lowercase();
    rest.starts_with(' ')
        && !(upto.ends_with('.') && SHORT.contains(&word.as_str()))
        && !rest.trim_start().starts_with(|c: char| c.is_lowercase() || c.is_ascii_digit())
}

/// Say the words. `done` fires when speaking has finished (or could not start), so the mic can come back on.
pub fn say(words: String) -> oneshot::Receiver<()> {
    let (tx, rx) = oneshot::channel();
    // "Speak replies" off: nothing is said aloud, whoever asks (reminders, confirmations, drafts). It stays on screen.
    if !enabled() {
        let _ = tx.send(());
        return rx;
    }
    note_said(&words);
    if crate::testhook::enabled() {
        crate::testhook::log_always("speak", &words);
        line_ends(Some(line_starts()));
        let _ = tx.send(());
        return rx;
    }
    let id = line_starts();
    let speaker = SPEAKER.get_or_init(|| Mutex::new(start()));
    let _ = speaker.lock().unwrap_or_else(|e| e.into_inner()).send((words, id, tx));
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
    let piper_voice = if pack_of(current_voice()).is_some() { 0 } else { current_voice() };
    let id = VOICES[piper_voice].1.trim_end_matches("+butler");
    let model = if id == VOICES[0].1 {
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
    /// Sentences asked for but cut off before they were played: their files are thrown away at the next reply.
    owed: u32,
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
    let voice = if pack_of(voice).is_some() { usize::MAX } else { voice };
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
        .args(["--length_scale", if is_butler(voice) { "1.08" } else { "1.0" }, "--sentence_silence", "0.15"])
        .current_dir(exe.parent()?)
        .creation_flags(0x0800_0000)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let stdin = child.stdin.take()?;
    let out = std::io::BufRead::lines(std::io::BufReader::new(child.stdout.take()?));
    Some(PiperVoice { voice, served: 0, owed: 0, child, stdin, out })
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
    let trip = SLOW_RUN.fetch_add(1, Ordering::SeqCst) + 1 >= 2;
    if trip {
        // Counted afresh after a switch, so a voice picked again is not dropped after one slow line.
        SLOW_RUN.store(0, Ordering::SeqCst);
    }
    trip
}

/// 1.6.41: a Kokoro voice runs in jarvis-tts.exe (next to jarvis.exe; same pipe protocol as piper.exe: one line of
/// text in, one WAV path out). None (then Piper speaks) when the voice is not Kokoro, the model is still downloading,
/// or the helper is missing. OWNER: speech.rs TEST: cargo test --lib voice_
#[cfg(target_os = "windows")]
fn spawn_kokoro(voice: usize, out: &std::path::Path) -> Option<PiperVoice> {
    use std::os::windows::process::CommandExt;
    let (pack, speaker) = pack_of(voice)?;
    if !pack_ready(pack) {
        prefetch(pack, false);
        return None;
    }
    let exe = std::env::current_exe().ok()?.parent()?.join("jarvis-tts.exe");
    if !exe.exists() {
        return None;
    }
    let mut child = std::process::Command::new(&exe)
        .arg(pack.2)
        .arg(pack_dir(pack)?)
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
    Some(PiperVoice { voice, served: 0, owed: 0, child, stdin, out: lines })
}

#[cfg(target_os = "windows")]
fn speak_with_piper(p: &mut PiperVoice, parts: &[String], cut_gen: u64) -> Spoke {
    use std::io::Write;
    let cut = || STOP_GEN.load(Ordering::SeqCst) != cut_gen;
    // 1.6.46: the engine is kept (its model stays loaded) when a reply is cut off; what it still owed is dropped here.
    while p.owed > 0 {
        let Some(Ok(path)) = p.out.next() else { return Spoke::Broke(0) };
        let _ = std::fs::remove_file(path.trim());
        p.owed -= 1;
    }
    let ask = |p: &mut PiperVoice, i: usize| -> bool {
        let Some(x) = parts.get(i) else { return true };
        p.owed += 1;
        writeln!(p.stdin, "{x}").and_then(|_| p.stdin.flush()).is_ok()
    };
    // The next sentence is made while this one plays, never more than one ahead.
    if !ask(p, 0) || !ask(p, 1) {
        return Spoke::Broke(0);
    }
    let asked = std::time::Instant::now();
    for i in 0..parts.len() {
        if cut() {
            return Spoke::Cut;
        }
        let waiting = std::time::Instant::now();
        let Some(Ok(path)) = p.out.next() else { return Spoke::Broke(i) };
        p.owed -= 1;
        if i > 0 && waiting.elapsed().as_millis() > 150 {
            crate::testhook::log_always("voice_gap_ms", &waiting.elapsed().as_millis().to_string());
        }
        if i > 0 && !ask(p, i + 1) {
            return Spoke::Broke(i);
        }
        if i == 0 {
            let waited = asked.elapsed().as_millis() as u64;
            crate::testhook::log_always("voice_first_ms", &format!("{} {waited}", VOICES.get(p.voice).map_or("?", |v| v.0)));
            if p.served > 0 && pack_of(p.voice).is_some() && kokoro_too_slow(waited) {
                // Two slow first sentences in a row: Piper from the next reply on, and Jarvis says so once.
                if let Some(f) = voice_file() {
                    let _ = crate::settings::write_whole(&f, "Alan");
                }
                SLOW_SWITCHED.store(true, Ordering::SeqCst);
            }
            p.served += 1;
        }
        let path = std::path::PathBuf::from(path.trim());
        let bytes = std::fs::read(&path);
        let _ = std::fs::remove_file(&path);
        let Some((pcm, rate)) = bytes.ok().and_then(|b| parse_wav(&b)) else { return Spoke::Broke(i) };
        let mut pcm = to_24k(&pcm, rate);
        if is_butler(p.voice) {
            pcm = butler_polish(&pcm);
        }
        if crate::audio::speak_pcm(&pcm, &cut).is_err() {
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
        // 1.6.46: the natural voices download once in the background (129 MB), so a later switch is instant.
        adopt_default_voice();
        prefetch(SUPERTONIC, true);
        let mut piper = spawn_piper();
        if piper.is_none() {
            voice = warm();
        }
        for (words, id, done) in rx {
            if voice.as_mut().is_some_and(|(c, _, _)| !matches!(c.try_wait(), Ok(None))) {
                voice = None;
            }
            // A new voice was picked ("change your voice"): the engine is started again with that voice's model.
            // 1.6.47: while a voice is still downloading, the stand-in (Alan) stays warm instead of restarting every reply.
            let waiting = pack_of(current_voice()).is_some_and(|(pack, _)| !pack_ready(pack));
            if piper.as_ref().is_some_and(|p| p.voice != current_voice() && !(p.voice == usize::MAX && waiting)) {
                if let Some(mut old) = piper.take() {
                    let _ = old.child.kill();
                    let _ = old.child.wait();
                }
            }
            // Every engine (Oscar, Kokoro, the Piper stand-in, Windows) gets the same spoken text.
            let line = spoken_words::plain(&words.replace(['\r', '\n'], " "));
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
                    Spoke::Cut => from = parts.len(),
                    Spoke::Broke(i) => {
                        from = i;
                        // 1.6.41: a Kokoro helper that fails twice in a row hands over to Piper (Alan), never silence.
                        if piper.as_ref().is_some_and(|d| pack_of(d.voice).is_some())
                            && KOKORO_FAILS.fetch_add(1, Ordering::SeqCst) + 1 >= 2
                        {
                            if let Some(f) = voice_file() {
                                let _ = crate::settings::write_whole(&f, "Alan");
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
                crate::testhook::log_always("voice_switch", "too slow, Piper now");
                let _ = say("That voice was too slow on this laptop, so I've switched to Alan.".to_owned());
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
            line_ends(Some(id));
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
        for (_, id, done) in rx {
            line_ends(Some(id));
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
        assert_eq!(VOICES[current_voice()].0, "Oscar");
        assert_eq!(voice_alias("default"), Some(DEFAULT_VOICE));
        assert_eq!(voice_alias("Oscar"), VOICES.iter().position(|v| v.1 == "super:6"));
        assert_eq!(voice_alias("piper"), Some(0));
        assert_eq!(voice_alias("Lily"), VOICES.iter().position(|v| v.0 == "Lily"));
        let r = voice_command("use the Piper voice").expect("switch");
        assert_eq!(VOICES[current_voice()].0, "Alan");
        assert!(r.split_whitespace().count() <= 12, "{r}");
        voice_command("switch to the Emma voice").expect("switch");
        assert_eq!(VOICES[current_voice()].0, "Emma");
        // 1.6.47: an older saved voice gives way to Oscar once; a pick after that is kept.
        adopt_default_voice();
        assert_eq!(VOICES[current_voice()].0, "Oscar");
        voice_command("switch to the Emma voice").expect("switch");
        adopt_default_voice();
        assert_eq!(VOICES[current_voice()].0, "Emma");
        assert!(voice_command("what's the weather").is_none());
        assert!(voice_command("I like your voice").is_none());
        assert_eq!(VOICES.iter().filter(|v| v.1.starts_with("kokoro:")).count(), 17);
        assert!(voice_names().contains("George") && voice_names().contains("Windows"));
        let _ = std::fs::remove_dir_all(&home);
    }


    #[test]
    fn voice_butler_is_a_pick_not_the_default_and_the_polish_is_safe() {
        let butler = voice_alias("Butler").expect("listed");
        for t in ["use Butler", "Jarvis, use the butler voice", "switch to the Butler voice please"] {
            assert_eq!(read_voice(t, 1), Some(VoicePick::Named(butler)), "{t}");
        }
        assert_eq!(VOICES[DEFAULT_VOICE].0, "Oscar");
        assert_eq!(VOICES.iter().enumerate().filter(|(n, _)| is_butler(*n)).count(), 1);
        assert!(pack_of(butler).is_none(), "nothing to download");
        assert_eq!(VOICES[butler].1.trim_end_matches("+butler"), VOICES[0].1);
        // Full-scale speech-like input: same peak, no wrap-around, 40 ms longer; silence and nothing stay as they are.
        let x: Vec<i16> = (0..24_000).map(|i| ((i as f32 * 0.05).sin() * (i as f32 * std::f32::consts::PI * 5.0 / 24_000.0).sin() * 32_767.0) as i16).collect();
        let y = butler_polish(&x);
        let top = |v: &[i16]| v.iter().map(|s| i32::from(*s).abs()).max().unwrap_or(0);
        assert_eq!(y.len(), x.len() + 960);
        assert!((top(&y) - top(&x)).abs() <= 2, "{} {}", top(&y), top(&x));
        let jump = |v: &[i16]| v.windows(2).map(|w| (i32::from(w[0]) - i32::from(w[1])).abs()).max().unwrap_or(0);
        assert!(jump(&y) < 2 * jump(&x), "no clicks: {} {}", jump(&y), jump(&x));
        assert_eq!(butler_polish(&[0; 50]), vec![0; 50]);
        assert!(butler_polish(&[]).is_empty());
        // By hand: BUTLER_IN=<wav> BUTLER_OUT=<raw 24 kHz s16le> puts a real sentence through the same code.
        if let (Some(i), Some(o)) = (std::env::var_os("BUTLER_IN"), std::env::var_os("BUTLER_OUT")) {
            let (pcm, rate) = parse_wav(&std::fs::read(i).expect("wav")).expect("16-bit wav");
            let raw: Vec<u8> = butler_polish(&to_24k(&pcm, rate)).iter().flat_map(|s| s.to_le_bytes()).collect();
            std::fs::write(o, raw).expect("write");
        }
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
        assert_eq!(name("change your voice to George"), Some("George"));
        assert_eq!(name("use Alan's voice"), Some("Alan"));
        assert_eq!(name("switch to the Emma voice please"), Some("Emma"));
        for t in ["Set up a voice call with Sarah", "Use the voice memo app to record Adam", "try Windows voice typing", "use voice search to find Lily"] {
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
        assert!(!kokoro_too_slow(3100), "picked again: one slow line is not enough");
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
    fn summary_never_stops_at_an_abbreviation_or_mid_phrase() {
        let s = "The meeting is at 3 p.m. on Tuesday with Dr. Smith in the city, sir.";
        assert_eq!(summary(s).unwrap(), s);
        assert_eq!(summary("Done, sir. I put it in approx. 5 minutes ago.").unwrap(), "Done, sir. I put it in approx. 5 minutes ago.");
        let long = "I found the three emails from the landlord about the lease renewal and the new rent, \
                    then checked your calendar for a time to call him back so I drafted a short polite reply for you to read";
        assert_eq!(summary(long).unwrap(), "I found the three emails from the landlord about the lease renewal and the new rent.");
    }

    #[test]
    fn a_short_answer_to_jarvis_own_question_is_heard() {
        let ask = "Which one, Bondi or Manly?";
        assert!(!echo_of("Bondi.", ask, false));
        assert!(!echo_of("send it", "Should I send it or delete it?", false));
        assert!(echo_of("Bondi.", ask, true), "while it plays it is the speakers");
        assert!(echo_of("Bondi or Manly", ask, false));
        assert!(echo_of("Yes, sir.", "Yes, sir: 7am looks good.", false), "nothing was asked");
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

    /// Joel's own record, 22 Dec 2026 5:09 to 5:12pm: what Jarvis said and what its mic read back.
    #[test]
    fn echo_from_joels_22_dec_record() {
        let seven = "At 7am tomorrow Bondi is dry, about 23 degrees, with rain only building from the afternoon.";
        for heard in ["7am tomorrow on D is dry.", "And 7am tomorrow, Bondi's Dry, about 23 degrees.", "7am tomorrow, Bondi's Dry, about 23 degrees, with Rainn Only Bill.",
                      "About 7 a.m. tomorrow. Bondi is dry. About 23 degrees, with rain only built."] {
            assert!(is_echo(heard, seven), "{heard}");
        }
        let looks = "Yes, sir: 7am looks good, dry at about 23 degrees, before the afternoon rain builds.";
        for heard in ["Yes.", "Yes, sir.", "Yes, so 7 AM looks.", "Yes, sir. 7am looks good. Dry at about 20?"] {
            assert!(is_echo(heard, looks), "{heard}");
        }
        assert!(is_echo("I'll do that in about 14 hours, sir.", "I'll do that in about 14 hours, sir."));
        let screen = "That's what's on screen, sir: Bondi at 7am tomorrow, dry, about 23 degrees, rain building from the afternoon.";
        assert!(is_echo("That's what's on screen. Sir, Bondi at 7am tomorrow. Dry. About 23 degrees. Rain building from the afternoon.", screen));
        assert!(is_copy("14 hours from now is about 7 a.m. tomorrow.", "Understood, sir. Fourteen hours from now is about 7am tomorrow, and the forecast there is rain."));
        // What he really said in the same record is never taken for Jarvis.
        let rain = "Tomorrow the rain doesn't go away, sir: Bondi is dry until about noon, then showers build to a 75% chance around 6pm.";
        for (heard, said) in [("I only care about 7am.", rain), ("I currently care about 7am, so what's the weather at 7am tomorrow at Bondi?", rain),
                              ("So do you think we should call it 7am?", screen), ("Okay, can you please draw on screen what it's going to be?", seven),
                              ("Do you think it's worth going to the beach tomorrow?", seven), ("No, not that one", rain), ("Jarvis, stop.", rain)] {
            assert!(!is_echo(heard, said), "{heard}");
            assert!(!is_copy(heard, said), "{heard}");
        }
    }
}
