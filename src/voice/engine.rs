//! Windows speech engine: cpal microphone (through the audio backend) -> energy VAD and chunking
//! -> whisper.cpp (whisper-rs) on a worker thread. Fully local; nothing leaves the PC.
//!
//! The microphone is open only while listening: dropping the capture stream closes it.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, mpsc as std_mpsc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

use futures::StreamExt;
use tokio::sync::{mpsc, watch};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState};

use super::{
    VoiceEvent,
    interim::{Job, Pacer, coalesce, reopen_after_final, reopen_mic},
    phrase::clean_transcript,
    resample::i16_to_f32,
    vad::{Endpointer, Framer, dropped_blip},
};
use crate::audio::AudioBackend;

/// Nudges whisper toward the words the router and the dismiss phrases expect.
/// Jarvis 1.5.1 (item 9, Australian accent): widened with Joel's failed phrases and the 1.5.1 commands; measured on 24
/// Australian-accent clips (au-clips/asr-eval-19dec): base.en 24/24 exact with this hint vs 23/24 with the old one.
/// 1.6.29 (Joel 21 Dec 2026: "I said Bondi and it heard Bonne Beach"; his 5:22pm log also read "Banda", "Bontai"): Sydney
/// place names at the END (whisper keeps the last 224 prompt tokens; this hint is 221 GPT-2 tokens, measured).
const HINT: &str = "Jarvis. Open Claude. Open Claude Duet. Close tab. Close two tabs. Reopen the tabs. New tab. Next \
tab. Open Chrome, Edge, Outlook, Excel, Word, Notepad, WhatsApp, Spotify. Go back. Refresh. Scroll \
down. Dismiss Jarvis. You are dismissed. Open Chrome and go to instagram.com. Open Google Chrome and \
search YouTube. Open Discord, Slack, Teams, Zoom, Gmail, Claude, ChatGPT, Chrome, Firefox, \
Photoshop, Canva, PowerPoint, OneNote, Calculator, File Explorer, Paint, Instagram, TikTok, \
Facebook, Messenger, Xero, Google Docs, Google Sheets. Draw a rocket. Animate the rocket. Clear the \
drawings. Scroll down to the recipe on both tabs. Do you understand the task? Resume. Pause. Follow \
me on. Follow me off. Actually no, instead. After that, also. Chocolate cake recipe. Cookie recipe. \
In each tab. Weather in Bondi Beach, Coogee, Manly, Bronte, Cronulla, Sydney.";

/// whisper.cpp wants at least one second of audio.
const MIN_SAMPLES: usize = 17_600;

/// 1.5.4 (Joel's Wispr test 19 Dec 2026: speech reads went 0.6 s -> 23 s once Chrome and Claude were busy): whisper used
/// every core, so it fought Chrome and Claude for the CPU and its own worker threads waited on each other. Half the
/// logical cores (2 to 4) leaves room for the rest of the PC; on the graphics chip (Vulkan) the CPU threads barely matter.
/// OWNER: voice/engine.rs TEST: cargo test --lib threads_leave_room
pub(crate) fn threads_for(logical: usize) -> i32 {
    (logical / 2).clamp(2, 4) as i32
}

/// 1.5.31 (1.5.29 regression: with Vulkan off every read ran 1.4-1.6x slower on 2 threads, so an interim read came out
/// as a repeated phrase and restarted the task (K3), 'undo that' came out as 'and do that' (K7), the rocket never
/// animated (K2)). Speech runs on the CPU in this build (no vulkan feature), so CPU threads DO matter: every read uses
/// three quarters of the cores (3 of 4), as the pause read already did. A build with the graphics chip may go back to half.
/// FIX-CLASS speech-cpu-build-starved-of-threads
/// OWNER: voice/engine.rs TEST: cargo test --lib cpu_speech_threads
fn threads() -> i32 {
    cpu_speech_threads_for(thread::available_parallelism().map_or(4, |n| n.get()))
}

pub(crate) fn cpu_speech_threads_for(logical: usize) -> i32 {
    tail_threads_for(logical)
}

/// 1.5.21 (K5 1.07 s on the 4-core runner, 2 threads): a pause reading is a burst of about half a second that a stop
/// said during a task waits on, so it may use three quarters of the cores (3 of 4, 6 of 8) where the final and the
/// interims keep the half that leaves room for Chrome and Claude.
/// OWNER: voice/engine.rs TEST: cargo test --lib tail_threads
pub(crate) fn tail_threads_for(logical: usize) -> i32 {
    threads_for(logical).max((logical * 3 / 4) as i32).min(8)
}

/// 1.5.4: Windows 11 slows down ("power throttles") a background app on a laptop: its threads go to the slow cores at low
/// clock. Jarvis is always a background app (it never takes focus), so its speech reads got slower the moment Chrome was
/// in front. Opt the whole process out of that, and run it a notch above normal so a busy Chrome cannot starve it.
pub fn opt_out_of_background_throttling() {
    #[cfg(target_os = "windows")]
    unsafe {
        use windows_sys::Win32::System::Threading::{
            ABOVE_NORMAL_PRIORITY_CLASS, GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
            PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetPriorityClass, SetProcessInformation,
        };
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
            StateMask: 0,
        };
        let ok = SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            &state as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
        let pri = SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS);
        crate::testhook::log_always("throttle_opt_out", format!("power={} priority={}", ok != 0, pri != 0));
    }
}

fn load(model: &Path) -> Result<WhisperState, String> {
    let path = model.to_str().ok_or("model path is not valid UTF-8")?;
    let ctx = WhisperContext::new_with_params(path, WhisperContextParameters::default())
        .map_err(|e| format!("could not load speech model: {e}"))?;
    let state = ctx.create_state().map_err(|e| format!("could not start speech model: {e}"))?;
    // 1.5.4: which chip reads speech (Vulkan graphics chip or CPU), so a laptop test record shows it.
    crate::testhook::log_always(
        "asr_backend",
        format!("threads={} model={} (the chip is in the whisper_backend_init_gpu line of the app log)", threads(), model.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()),
    );
    Ok(state)
}

/// Encoder window for a clip: whisper's encoder always runs a 30 s window (1500 positions, 50 per
/// second) unless told otherwise, which made a 2 s command cost the same as 30 s of speech. Size it
/// to the clip plus a margin, never below 512 positions (about 10 s) so accuracy holds.
pub fn audio_ctx_for(samples: usize) -> i32 {
    audio_ctx_with_floor(samples, 512)
}

fn audio_ctx_with_floor(samples: usize, floor: usize) -> i32 {
    let need = samples * 50 / 16_000 + 128;
    let rounded = need.div_ceil(64) * 64;
    rounded.clamp(floor, 1500) as i32
}

/// 1.5.20 (K5: 'actually, don't do that' stopped 1.48 s after the last word, 0.7 s of it reading 1.6 s of audio): the fast
/// model's pause and interim readings of a short clip use a 320-position window (6.4 s) instead of 512 (10 s), about a third
/// less encoder work. The accurate final keeps 512, so the words a task is judged on are unchanged.
/// OWNER: voice/engine.rs TEST: cargo test --lib fast_reading_window
pub fn audio_ctx_fast(samples: usize) -> i32 {
    audio_ctx_with_floor(samples, 256)
}

/// whisper's own doubt that a finished sentence holds speech (its no-speech probability) above which Jarvis
/// treats the words as unsure.
const UNSURE_NO_SPEECH: f32 = 0.8;

fn transcribe(state: &mut WhisperState, audio: &[f32]) -> Result<String, String> {
    transcribe_with_doubt(state, audio).map(|(text, _)| text)
}

/// The words and the highest no-speech probability of any segment.
/// 1.5.1: set when a pause read (Tail) is queued; an interim read still running is stale, so it stops at once
/// instead of holding the CPU while the reading that starts the task waits behind it.
static TAIL_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// FIX-CLASS stale-reading-after-final (1.5.2, Suite K5 run 50435408343: the same sentence was read 3 times, the third an
/// interim AFTER its final, 2.5 s of CPU that the next words, "actually, don't do that", queued behind). Counts finished
/// sentences; an interim read taken before the latest final is dropped, or stopped if already running.
/// OWNER: voice/engine.rs TEST: cargo test --lib stale_reading
static SENTENCES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The capture loop's "a sentence is open now", for the worker to reopen it after an earlier sentence's final.
static TALKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 1.5.2 (K5: 5.8 s to read 1.1 s of audio while Chrome and Claude were busy finishing a task): the speech threads run
/// above normal priority on Windows, so a stop said during a task is read in time. Audio capture is untouched.
fn speech_thread_priority() {
    #[cfg(target_os = "windows")]
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

/// Whether a running interim reading must stop: a newer final always stops it; a pending pause read stops it too, except
/// while a task runs and it has already run `KEEP_AFTER_MS` (see 1.6.24 note in transcribe_inner).
pub(crate) const KEEP_AFTER_MS: u128 = 100;
pub(crate) fn abort_interim(task: bool, running_ms: u128, taken_at: u64) -> bool {
    abort_decision(stale_reading(taken_at), TAIL_PENDING.load(std::sync::atomic::Ordering::SeqCst), task, running_ms)
}

fn abort_decision(stale: bool, tail_pending: bool, task: bool, running_ms: u128) -> bool {
    stale || (tail_pending && !(task && running_ms >= KEEP_AFTER_MS))
}

pub(crate) fn stale_reading(taken_at: u64) -> bool {
    taken_at < SENTENCES.load(std::sync::atomic::Ordering::SeqCst)
}

fn transcribe_with_doubt(state: &mut WhisperState, audio: &[f32]) -> Result<(String, f32), String> {
    transcribe_inner(state, audio, false, false)
}

fn transcribe_tail(state: &mut WhisperState, audio: &[f32]) -> Result<(String, f32), String> {
    transcribe_inner(state, audio, false, true)
}

fn transcribe_interim(state: &mut WhisperState, audio: &[f32]) -> Result<(String, f32), String> {
    transcribe_inner(state, audio, true, true)
}

/// Jarvis 1.3.0: the fast and the accurate model never run at once. Both use every core, and on the real-voice
/// test two passes together took 4 s where one alone takes well under 1 s. The quick read is queued first
/// (210 ms of quiet against the final's 540 ms), so it goes first.
static CPU: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The quick reader: readings of a sentence still being spoken (the bubble, the early starts).
/// FIX-CLASS bubble-words-from-the-weakest-model (1.6.46, Joel 22 Dec 2026: "Oftentimes I do see it getting many words wrong that can
/// often make contradictions to what I actually said"; his record: "coog 7am", "what time of date is the rain go away"; both were
/// right in the accurate final, too late). Parakeet in jarvis-tts.exe --listen (downloaded once, 501 MB); whisper tiny until it is there, or if it dies.
/// OWNER: voice/engine.rs TEST: tests/quick_reader.sh
enum Quick {
    Parakeet { child: std::process::Child, input: std::process::ChildStdin, lines: std::io::Lines<std::io::BufReader<std::process::ChildStdout>> },
    Whisper(WhisperState),
}

impl Drop for Quick {
    fn drop(&mut self) {
        if let Quick::Parakeet { child, .. } = self {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Quick {
    fn start(dir: &Path) -> Option<Self> {
        Self::parakeet(dir).or_else(|| Self::whisper(dir))
    }

    fn whisper(dir: &Path) -> Option<Self> {
        let tiny = dir.join("ggml-tiny.en.bin");
        tiny.is_file().then(|| load(&tiny).ok()).flatten().map(Quick::Whisper)
    }

    fn parakeet(dir: &Path) -> Option<Self> {
        use std::io::BufRead;
        let exe = dir.join(if cfg!(windows) { "jarvis-tts.exe" } else { "jarvis-tts" });
        let model = crate::speech::reader_dir()?;
        if !exe.is_file() {
            return None;
        }
        let mut cmd = std::process::Command::new(&exe);
        cmd.arg("--listen").arg(&model).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_8000); // no window, above normal priority like the rest of the speech work
        }
        let mut child = cmd.spawn().ok()?;
        let input = child.stdin.take()?;
        let mut lines = std::io::BufReader::new(child.stdout.take()?).lines();
        let ready = matches!(lines.next(), Some(Ok(l)) if l == "ready");
        crate::testhook::log_always("asr_backend", format!("quick reader parakeet ready={ready}"));
        let quick = Quick::Parakeet { child, input, lines };
        ready.then_some(quick)
    }

    /// The words, or None when the reading was dropped as stale. A helper that dies hands over to whisper tiny for good.
    fn read(&mut self, dir: &Path, audio: &[f32], tail: bool) -> Option<String> {
        use std::io::Write;
        let (input, lines) = match self {
            Quick::Whisper(state) => {
                return if tail { transcribe_tail(state, audio) } else { transcribe_interim(state, audio) }.ok().map(|(t, _)| t);
            }
            Quick::Parakeet { input, lines, .. } => (input, lines),
        };
        if !tail && TAIL_PENDING.load(Ordering::SeqCst) {
            return None;
        }
        let began = std::time::Instant::now();
        let cpu = CPU.lock().unwrap_or_else(|e| e.into_inner());
        let waited = began.elapsed().as_millis();
        let mut raw = Vec::with_capacity(4 + audio.len() * 4);
        raw.extend_from_slice(&(audio.len() as u32).to_le_bytes());
        audio.iter().for_each(|s| raw.extend_from_slice(&s.to_le_bytes()));
        let line = input.write_all(&raw).and_then(|_| input.flush()).ok().and_then(|_| lines.next()).and_then(Result::ok);
        drop(cpu);
        match line {
            Some(text) => {
                crate::testhook::log_always("asr_ms", format!("{} wait={waited} audio={:.1}s quick", began.elapsed().as_millis(), audio.len() as f64 / 16_000.0));
                Some(clean_transcript(&space_before_dollar(&text)))
            }
            None => {
                crate::testhook::log_always("asr_backend", "quick reader died, whisper tiny now");
                *self = Self::whisper(dir)?;
                self.read(dir, audio, tail)
            }
        }
    }
}

/// Parakeet writes "is$499": put the space back after a lower-case word ("US$5" and "A$5" stay).
fn space_before_dollar(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    for c in text.chars() {
        if c == '$' && out.ends_with(|p: char| p.is_lowercase()) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

#[test]
fn quick_reader_space_before_dollar() {
    assert_eq!(space_before_dollar("it is$499 a month"), "it is $499 a month");
    assert_eq!(space_before_dollar("US$5, A$5 and $6"), "US$5, A$5 and $6");
}

/// One quick reading of 16 kHz mono samples (`jarvis transcribe --quick`, the CI self-test).
pub fn quick_samples(model: &Path, audio: &[f32]) -> Result<String, String> {
    let dir = model.parent().ok_or("no model folder")?;
    let mut quick = Quick::start(dir).ok_or("no quick reader next to the speech model")?;
    if !matches!(quick, Quick::Parakeet { .. }) {
        return Err("the quick reader fell back to whisper tiny".into());
    }
    let t = std::time::Instant::now();
    let text = quick.read(dir, audio, true).ok_or("quick reader gave nothing")?;
    eprintln!("jarvis: quick reader | transcribe_ms={}", t.elapsed().as_millis());
    Ok(text)
}

fn transcribe_inner(state: &mut WhisperState, audio: &[f32], interim: bool, fast: bool) -> Result<(String, f32), String> {
    if interim && TAIL_PENDING.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("stale interim".into());
    }
    let started = std::time::Instant::now();
    let mut samples = audio.to_vec();
    if samples.len() < MIN_SAMPLES {
        samples.resize(MIN_SAMPLES, 0.0);
    }
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_language(Some("en"));
    params.set_translate(false);
    params.set_no_context(true);
    params.set_single_segment(true);
    params.set_suppress_blank(true);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    params.set_n_threads(if fast && !interim { tail_threads_for(thread::available_parallelism().map_or(4, |n| n.get())) } else { threads() });
    // 1.6.44 gap b: the person's own names (memory, vocabulary.txt) are added to the speech prompt.
    let hint = super::polish::current_hint(HINT);
    params.set_initial_prompt(&hint);
    params.set_audio_ctx(if fast { audio_ctx_fast(samples.len()) } else { audio_ctx_for(samples.len()) });
    params.set_no_timestamps(true);
    params.set_temperature_inc(0.0);
    if interim {
        let taken_at = SENTENCES.load(std::sync::atomic::Ordering::SeqCst);
        // 1.6.24 (Suite K5 on 1.6.23, 1.159 s): while a task runs, an interim already running 100 ms is already deep in its read and its
        // words ("Actually, don't do ...") can stop the task by themselves; aborting it for the pause read threw that work
        // away and the pause read then started ~200 ms late (log: pause at last word + 0.55 s, read began + 0.76 s).
        // OWNER: voice/engine.rs TEST: cargo test --lib keep_running_interim
        let began = std::time::Instant::now();
        let task = crate::voice::interim::busy_or_recent();
        params.set_abort_callback_safe(move || abort_interim(task, began.elapsed().as_millis(), taken_at));
    }
    let cpu = CPU.lock().unwrap_or_else(|e| e.into_inner());
    let waited = started.elapsed().as_millis();
    state.full(params, &samples).map_err(|e| e.to_string())?;
    drop(cpu);
    // 1.5.1: the speech read is half of the last-word-to-action time on the runner; log it so a test shows which half.
    crate::testhook::log_always("asr_ms", format!("{} wait={waited} audio={:.1}s", started.elapsed().as_millis(), samples.len() as f64 / 16_000.0));
    let mut text = String::new();
    let mut doubt = 0f32;
    for segment in state.as_iter() {
        doubt = doubt.max(segment.no_speech_probability());
        text.push_str(&segment.to_str_lossy().map_err(|e| e.to_string())?);
        text.push(' ');
    }
    tracing::info!(target: "jarvis::voice", "transcribed {:.1}s of audio in {} ms", samples.len() as f64 / 16_000.0, started.elapsed().as_millis());
    Ok((clean_transcript(&text), doubt))
}

/// One-shot transcription of 16 kHz mono samples. Used by `jarvis transcribe` (the CI self-test).
pub fn transcribe_samples(model: &Path, audio: &[f32]) -> Result<String, String> {
    let mut state = load(model)?;
    let t = std::time::Instant::now();
    let text = transcribe(&mut state, audio);
    eprintln!("jarvis: {} | transcribe_ms={}", whisper_rs::print_system_info(), t.elapsed().as_millis());
    text
}

#[cfg(test)]
mod stale_reading_tests {
    use super::*;
    #[test]
    fn keep_running_interim_while_a_task_runs() {
        assert!(abort_decision(false, true, false, 900), "no task: a pause read always cancels an interim");
        assert!(abort_decision(false, true, true, 50), "task, just started: cancel");
        assert!(!abort_decision(false, true, true, 250), "task, nearly done: let it finish");
        assert!(abort_decision(true, true, true, 250), "a final still stops it");
        assert!(!abort_decision(false, false, true, 250));
    }

    #[test]
    fn stale_reading_after_a_final_is_dropped() {
        let before = SENTENCES.load(Ordering::SeqCst);
        assert!(!stale_reading(before));
        SENTENCES.fetch_add(1, Ordering::SeqCst);
        assert!(stale_reading(before), "a reading taken before the final must be dropped");
        assert!(!stale_reading(SENTENCES.load(Ordering::SeqCst)));
    }
}

#[cfg(test)]
mod mic_tests {
    use std::sync::atomic::AtomicUsize;

    use futures::{future::BoxFuture, stream::BoxStream};

    use super::*;
    use crate::{audio::AudioError, models::Pcm};

    /// The first stream fails (the default device changed), the next one stays open.
    struct ChangedOnce(AtomicUsize);

    impl AudioBackend for ChangedOnce {
        fn capture_16k(&self) -> BoxStream<'static, Result<Pcm, AudioError>> {
            if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                Box::pin(futures::stream::iter([Err(AudioError::Capture("device changed".into()))]).chain(futures::stream::pending()))
            } else {
                Box::pin(futures::stream::pending())
            }
        }
        fn play_24k(&self, _: Pcm) -> BoxFuture<'_, Result<(), AudioError>> {
            Box::pin(async { Ok(()) })
        }
        fn flush_playback(&self) -> BoxFuture<'_, Result<(), AudioError>> {
            Box::pin(async { Ok(()) })
        }
        fn is_playing(&self) -> bool {
            false
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_changed_microphone_is_opened_again_without_a_message() {
        let audio = Arc::new(ChangedOnce(AtomicUsize::new(0)));
        let (listen, listen_rx) = watch::channel(true);
        let (utterances, _keep) = std_mpsc::channel();
        let (events, mut heard) = mpsc::unbounded_channel();
        let task = tokio::spawn(capture_loop(audio.clone(), listen_rx, utterances, None, events, Arc::new(AtomicBool::new(false))));
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        assert_eq!(audio.0.load(Ordering::SeqCst), 2);
        assert!(heard.try_recv().is_err(), "no microphone message");
        drop(listen);
        task.abort();
    }
}

#[cfg(test)]
mod thread_tests {
    use super::threads_for;
    #[test]
    fn threads_leave_room_for_chrome_and_claude() {
        assert_eq!(threads_for(2), 2);
        assert_eq!(threads_for(4), 2);
        assert_eq!(threads_for(8), 4);
        assert_eq!(threads_for(16), 4);
    }
}

#[cfg(test)]
mod ctx_tests {
    use super::audio_ctx_for;
    #[test]
    fn cpu_speech_threads() {
        // no vulkan feature in this build: three quarters of the cores on every read
        assert_eq!(super::cpu_speech_threads_for(4), 3);
        assert_eq!(super::cpu_speech_threads_for(8), 6);
        assert_eq!(super::cpu_speech_threads_for(2), 2);
    }

    #[test]
    fn tail_threads() {
        assert_eq!(super::tail_threads_for(4), 3);
        assert_eq!(super::tail_threads_for(8), 6);
        assert_eq!(super::tail_threads_for(2), 2);
    }

    #[test]
    fn fast_reading_window_is_smaller_for_short_clips() {
        assert!(super::audio_ctx_fast(25_600) < audio_ctx_for(25_600));
    }

    #[test]
    fn short_clips_get_a_small_window_long_ones_the_full_one() {
        assert_eq!(audio_ctx_for(32_000), 512);
        assert_eq!(super::audio_ctx_fast(32_000), 256);
        assert_eq!(super::audio_ctx_fast(16_000 * 12), 768);
        assert_eq!(audio_ctx_for(16_000 * 12), 768);
        assert_eq!(audio_ctx_for(16_000 * 15), 896);
        assert_eq!(audio_ctx_for(16_000 * 40), 1500);
    }
}

pub struct Engine {
    listen: watch::Sender<bool>,
}

impl Engine {
    /// Starts the model loader and the capture task. `model` is `None` when no file was found: the
    /// engine then reports `Unavailable` instead of listening. Must be called inside a tokio runtime.
    pub fn start(
        model: Option<PathBuf>,
        audio: Arc<dyn AudioBackend>,
        events: mpsc::UnboundedSender<VoiceEvent>,
    ) -> Self {
        opt_out_of_background_throttling();
        let (listen, listen_rx) = watch::channel(false);
        let (utterances, utterance_rx) = std_mpsc::channel::<Job>();
        let busy = Arc::new(AtomicBool::new(false));
        let worker_busy = busy.clone();
        let sink = events.clone();
        let ready = model.is_some();
        // Jarvis 1.3.0 (Joel 18 Dec 2026 10:20pm: about 1.5 s from his last word): readings of a sentence still
        // being spoken run on the small fast model (ggml-tiny.en.bin, when shipped next to the main one) in their
        // own thread, so they never wait behind, or delay, the accurate final pass. The final still uses the main
        // model and still decides anything a reading did not already settle.
        let fast_dir = model
            .as_ref()
            .and_then(|m| m.parent().map(Path::to_path_buf))
            .filter(|d| crate::speech::reader_dir().is_some() || (d.join("ggml-tiny.en.bin").is_file() && model != Some(d.join("ggml-tiny.en.bin"))));
        crate::speech::prefetch_reader();
        let interims = fast_dir.map(|dir| {
            let (tx, rx) = std_mpsc::channel::<(u64, Job)>();
            let (sink, busy) = (events.clone(), busy.clone());
            let _ = thread::Builder::new().name("jarvis-stt-fast".into()).spawn(move || {
                speech_thread_priority();
                let Some(mut quick) = Quick::start(&dir) else {
                    return;
                };
                // The helper failed once: stay on whisper tiny until the next start.
                let mut died = matches!(quick, Quick::Whisper(_)) && crate::speech::reader_dir().is_some();
                while let Ok(first) = rx.recv() {
                    // Downloaded while Jarvis was running: used from the next sentence.
                    if matches!(quick, Quick::Whisper(_))
                        && !died
                        && crate::speech::reader_dir().is_some()
                    {
                        match Quick::parakeet(&dir) {
                            Some(better) => quick = better,
                            None => died = true,
                        }
                    }
                    let mut newest = first;
                    while let Ok(more) = rx.try_recv() {
                        newest = more;
                    }
                    let (taken_at, newest) = newest;
                    let (audio, tail) = match newest {
                        // A pause read (Tail) is kept: it is the fast early start, quicker than the final.
                        Job::Interim(_) if stale_reading(taken_at) => (None, false),
                        Job::Interim(audio) => (Some(audio), false),
                        Job::Tail(audio) => (Some(audio), true),
                        Job::Final(_) => (None, false),
                    };
                    // Everything queued is drained: the job in hand is the newest, so nothing is pending any more.
                    TAIL_PENDING.store(false, Ordering::SeqCst);
                    if let Some(audio) = audio
                        && let Some(text) = {
                            let was = matches!(quick, Quick::Parakeet { .. });
                            let text = quick.read(&dir, &audio, tail);
                            died |= was && matches!(quick, Quick::Whisper(_));
                            text
                        }
                        && !text.trim().is_empty()
                        && sink.send(if tail { VoiceEvent::Tail(text) } else { VoiceEvent::Partial(text) }).is_err()
                    {
                        return;
                    }
                    busy.store(false, Ordering::SeqCst);
                }
            });
            tx
        });
        let spawned = thread::Builder::new().name("jarvis-stt".into()).spawn(move || {
            speech_thread_priority();
            let Some(model) = model else {
                let _ = sink.send(VoiceEvent::Unavailable(super::model::describe(None)));
                return;
            };
            let _ = sink.send(VoiceEvent::Loading);
            let mut state = match load(&model) {
                Ok(state) => state,
                Err(message) => {
                    let _ = sink.send(VoiceEvent::Unavailable(message));
                    return;
                }
            };
            let _ = sink.send(VoiceEvent::Ready);
            while let Ok(first) = utterance_rx.recv() {
                // Readings of a sentence still being spoken go stale the moment a newer one or the final arrives.
                let mut batch = vec![first];
                while let Ok(more) = utterance_rx.try_recv() {
                    batch.push(more);
                }
                // The batch holds every queued reading, the Tail included: none is pending any more.
                TAIL_PENDING.store(false, Ordering::SeqCst);
                for job in coalesce(batch) {
                    match job {
                        Job::Interim(audio) => {
                            if let Ok((text, _)) = transcribe_interim(&mut state, &audio)
                                && !text.trim().is_empty()
                                && sink.send(VoiceEvent::Partial(text)).is_err()
                            {
                                return;
                            }
                        }
                        Job::Tail(audio) => {
                            if let Ok((text, _)) = transcribe_with_doubt(&mut state, &audio)
                                && !text.trim().is_empty()
                                && sink.send(VoiceEvent::Tail(text)).is_err()
                            {
                                return;
                            }
                        }
                        Job::Final(audio) => {
                            let (text, doubt) = transcribe_with_doubt(&mut state, &audio).unwrap_or_else(|e| {
                                tracing::warn!(target: "jarvis::voice", "transcription failed: {e}");
                                (String::new(), 0.0)
                            });
                            // Always report, even an empty result, so the pill stops showing "Hearing you".
                            let event = if doubt > UNSURE_NO_SPEECH && !text.trim().is_empty() {
                                VoiceEvent::Unsure(text)
                            } else {
                                VoiceEvent::Heard(text)
                            };
                            if sink.send(event).is_err() {
                                return;
                            }
                            if let Some(hearing) = reopen_after_final(TALKING.load(Ordering::SeqCst))
                                && sink.send(hearing).is_err()
                            {
                                return;
                            }
                        }
                    }
                }
                worker_busy.store(false, Ordering::SeqCst);
            }
        });
        if let Err(e) = spawned {
            let _ = events.send(VoiceEvent::Unavailable(format!("speech thread: {e}")));
        } else if ready {
            tokio::spawn(capture_loop(audio, listen_rx, utterances, interims, events, busy));
        }
        Self { listen }
    }

    pub fn set_listening(&self, on: bool) {
        self.listen.send_replace(on);
    }
}

async fn capture_loop(
    audio: Arc<dyn AudioBackend>,
    mut listen: watch::Receiver<bool>,
    utterances: std_mpsc::Sender<Job>,
    interims: Option<std_mpsc::Sender<(u64, Job)>>,
    events: mpsc::UnboundedSender<VoiceEvent>,
    busy: Arc<AtomicBool>,
) {
    let mut tries = 0;
    loop {
        if listen.wait_for(|on| *on).await.is_err() {
            return;
        }
        let began = tokio::time::Instant::now();
        let failed = session(&audio, &mut listen, &utterances, interims.as_ref(), &events, &busy).await;
        TALKING.store(false, Ordering::SeqCst);
        let Some(message) = failed else {
            tries = 0;
            continue;
        };
        if reopen_mic(&mut tries, began.elapsed()) {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            continue;
        }
        let _ = events.send(VoiceEvent::Mic(message));
        if listen.wait_for(|on| !*on).await.is_err() {
            return;
        }
    }
}

pub use super::SILENT_MIC;

/// Runs until listening is switched off (returns None) or the microphone fails (returns why).
async fn session(
    audio: &Arc<dyn AudioBackend>,
    listen: &mut watch::Receiver<bool>,
    utterances: &std_mpsc::Sender<Job>,
    interims: Option<&std_mpsc::Sender<(u64, Job)>>,
    events: &mpsc::UnboundedSender<VoiceEvent>,
    busy: &AtomicBool,
) -> Option<String> {
    let mut stream = audio.capture_16k();
    let mut framer = Framer::default();
    let mut endpointer = Endpointer::with_best_vad();
    let mut pacer = Pacer::default();
    // Joel 18 Dec 2026: the pill said Listening while nothing he said did anything. When Windows blocks the
    // microphone (privacy setting) or the default input is a dead device, capture delivers exact zeros; a real
    // microphone in a quiet room never does. After 3 s of pure zeros, say so on the pill instead of "Listening".
    let mut silent_samples: usize = 0;
    let mut silence_told = false;
    loop {
        tokio::select! {
            chunk = stream.next() => match chunk {
                Some(Ok(pcm)) => {
                    if !silence_told {
                        if pcm.iter().all(|s| *s == 0) {
                            silent_samples += pcm.len();
                        } else {
                            silent_samples = 0;
                        }
                        if silent_samples >= 16_000 * 3 {
                            silence_told = true;
                            tracing::warn!(target: "jarvis::voice", "microphone delivers only silence");
                            let _ = events.send(VoiceEvent::Mic(SILENT_MIC.into()));
                        }
                    }
                    for frame in framer.push(&i16_to_f32(&pcm)) {
                        let was_talking = endpointer.talking();
                        let fed = endpointer.feed(&frame);
                        TALKING.store(endpointer.talking(), Ordering::SeqCst);
                        if dropped_blip(was_talking, endpointer.talking(), fed.is_some()) {
                            SENTENCES.fetch_add(1, Ordering::SeqCst);
                            let _ = events.send(VoiceEvent::Heard(String::new()));
                        }
                        if let Some(sentence) = fed {
                            SENTENCES.fetch_add(1, Ordering::SeqCst);
                            let _ = utterances.send(Job::Final(sentence));
                        }
                        // Jarvis 1.3.0 tail read: the first ~210 ms pause in a sentence reads it at once, even while an
                        // older interim is still being read (the worker drops stale readings).
                        // 1.5.14: fires on the first of 210 ms energy quiet or Silero's tail point, once per pause.
                        let tail = endpointer.tail_due();
                        let hold = false; // 1.5.19: interims are never held after an early read (see controller prev_tail)
                        if (tail || (!hold && pacer.due(endpointer.talking(), endpointer.buffered_frames(), busy.load(Ordering::SeqCst))))
                            && let Some(so_far) = endpointer.snapshot()
                        {
                            busy.store(true, Ordering::SeqCst);
                            if tail {
                                TAIL_PENDING.store(true, Ordering::SeqCst);
                            }
                            let job = if tail { Job::Tail(so_far) } else { Job::Interim(so_far) };
                            match interims {
                                Some(fast) => { let _ = fast.send((SENTENCES.load(Ordering::SeqCst), job)); }
                                None => { let _ = utterances.send(job); }
                            }
                        }
                        if !was_talking && endpointer.talking() {
                            let _ = events.send(VoiceEvent::Hearing);
                        }
                    }
                }
                Some(Err(error)) => {
                    if endpointer.talking() {
                        let _ = events.send(VoiceEvent::Heard(String::new()));
                    }
                    return Some(format!("Microphone problem: {error}"));
                }
                None => {
                    if endpointer.talking() {
                        let _ = events.send(VoiceEvent::Heard(String::new()));
                    }
                    return Some("The microphone stopped".into());
                }
            },
            changed = listen.changed() => {
                if changed.is_err() || !*listen.borrow() {
                    return None;
                }
            }
        }
    }
}
