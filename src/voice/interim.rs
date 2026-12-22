//! Interim transcription (Skydive parity #3): while someone is still talking, whisper reads the growing
//! sentence about once a second so Jarvis can start early. Pure scheduling here; the engine runs whisper.

use std::time::Duration;

use super::{VoiceEvent, vad::FRAME};

/// The final of one sentence can arrive after the next one has started being heard, and it closes the box's "Hearing":
/// if the person is still talking, the new sentence is opened again so its early "stop" is acted on.
pub fn reopen_after_final(talking: bool) -> Option<VoiceEvent> {
    talking.then_some(VoiceEvent::Hearing)
}

/// How many times in a row a mic stream that ended with an error is opened again before saying so.
pub const MIC_REOPENS: u32 = 3;

/// Windows ends the stream when the default microphone changes (a headset plugged in), so it is opened again. One that
/// ran for a while starts the count over; `false` means give up and show the message.
pub fn reopen_mic(tries: &mut u32, ran: Duration) -> bool {
    if ran > Duration::from_secs(10) {
        *tries = 0;
    }
    let again = *tries < MIC_REOPENS;
    *tries = if again { *tries + 1 } else { 0 };
    again
}

/// Work for the speech thread.
#[derive(Debug, PartialEq)]
pub enum Job {
    Final(Vec<f32>),
    Interim(Vec<f32>),
    /// Jarvis 1.4.0: the reading at the first ~210 ms pause, i.e. the whole sentence so far as the person
    /// stopped. A Claude task may start from it at once (Joel 18 Dec 2026 11:12pm).
    Tail(Vec<f32>),
}

/// An interim reading is only worth it once there is something to read (1.5 s) ...
pub const MIN_FRAMES: usize = 1_500 / 30;
/// ... roughly once a second ...
pub const EVERY_FRAMES: usize = 1_000 / 30;
/// ... and not for long sentences, where each pass costs more and the final is near anyway (12 s).
pub const MAX_FRAMES: usize = 12_000 / 30;

const _: () = assert!(FRAME == 480);

/// 1.6.5 (Suite K5 on 1.6.5: "Actually, don't do that" is 1.6 s long, so no interim ever came and the stop waited for
/// the pause read, 1.08 s after the last word): while a task runs, a reading comes after 0.75 s of speech, so a change of
/// mind ("actually, don't do...") is caught mid-sentence. With no task running nothing changes (K12 first-action path).
/// OWNER: voice/interim.rs TEST: cargo test --lib task_running_reads_sooner
pub const MIN_FRAMES_TASK: usize = 750 / 30;

/// 1.6.24 (Suite K5, 1.019 s on 1.6.23 + keep-running-interim): while a task runs, readings follow each other every 300 ms
/// (one at a time, the thread being busy gates them), so "actually, don't do" is read before the last word ends and the
/// stop does not wait for the pause read. No task running: unchanged (once a second).
/// OWNER: voice/interim.rs TEST: cargo test --lib task_running_reads_often
pub const EVERY_FRAMES_TASK: usize = 300 / 30;

/// 1.6.44 gap a: set by the app while Jarvis's own voice is playing (see vad::tail_min_frames).
pub static SPEAKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A running task or Jarvis speaking: the only times a bare spoken "stop" must be read at the first pause. NOT the 10 s "acted
/// lately" clock, which is also true right after start-up and would change how an ordinary first sentence is read (K2, 1.6.44).
pub fn stop_relevant() -> bool {
    TASK_RUNNING.load(std::sync::atomic::Ordering::Relaxed) || SPEAKING.load(std::sync::atomic::Ordering::Relaxed)
}

/// Set by the app while a task runs.
pub static TASK_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 1.6.24 (Suite K5 on 1.6.24 repeats, 1.10-1.11 s): "scroll down to the recipe" runs as a quick local action, never a
/// Claude session, so TASK_RUNNING was false when "actually, don't do that" came and readings stayed once a second.
/// A change of mind follows an action, so for `RECENT_MS` after any action Jarvis reads as if a task were running.
/// OWNER: voice/interim.rs TEST: cargo test --lib recent_action_reads_often
pub const RECENT_MS: u64 = 10_000;
static ACTED_AT_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn now_ms() -> u64 {
    use std::sync::OnceLock;
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1
}

/// The app calls this when it carries out any action (a quick local one or a step of a task).
pub fn acted() {
    ACTED_AT_MS.store(now_ms(), std::sync::atomic::Ordering::Relaxed);
}

/// A task runs, or an action was carried out in the last `RECENT_MS`.
pub fn busy_or_recent() -> bool {
    let at = ACTED_AT_MS.load(std::sync::atomic::Ordering::Relaxed);
    TASK_RUNNING.load(std::sync::atomic::Ordering::Relaxed) || (at > 0 && now_ms().saturating_sub(at) < RECENT_MS)
}

/// Decides when to ask for an interim reading.
#[derive(Debug, Default)]
pub struct Pacer {
    since: usize,
}

impl Pacer {
    /// Called once per 30 ms frame. `busy` is true while the speech thread still owes an earlier interim,
    /// so readings never pile up and CPU stays bounded to one whisper pass at a time.
    pub fn due(&mut self, talking: bool, buffered_frames: usize, busy: bool) -> bool {
        self.due_with(talking, buffered_frames, busy, busy_or_recent())
    }

    pub fn due_with(&mut self, talking: bool, buffered_frames: usize, busy: bool, task: bool) -> bool {
        if !talking {
            self.since = 0;
            return false;
        }
        self.since += 1;
        let (min, every) = if task { (MIN_FRAMES_TASK, EVERY_FRAMES_TASK) } else { (MIN_FRAMES, EVERY_FRAMES) };
        if busy || self.since < every || !(min..=MAX_FRAMES).contains(&buffered_frames) {
            return false;
        }
        self.since = 0;
        true
    }
}

/// Drops every interim reading that a later job has made stale (a newer reading or the final sentence).
pub fn coalesce(jobs: Vec<Job>) -> Vec<Job> {
    let last = jobs.len().saturating_sub(1);
    jobs.into_iter()
        .enumerate()
        .filter(|(i, job)| !matches!(job, Job::Interim(_) | Job::Tail(_)) || *i == last)
        .map(|(_, job)| job)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readings_come_about_once_a_second_after_the_first_second_and_a_half() {
        let mut p = Pacer::default();
        let mut at = Vec::new();
        // 1.6.34: idle pacing asked for directly; `due` reads the shared "acted lately" clock, which another test
        // running at the same moment can set, and this check then failed at random in the full suite.
        for frame in 1..=200 {
            if p.due_with(true, frame, false, false) {
                at.push(frame);
            }
        }
        assert_eq!(at[0], MIN_FRAMES);
        assert!(at.windows(2).all(|w| w[1] - w[0] == EVERY_FRAMES), "{at:?}");
        assert!(*at.last().unwrap() <= MAX_FRAMES);
    }

    #[test]
    fn task_running_reads_sooner() {
        let mut p = Pacer::default();
        assert_eq!((1..=200).find(|f| p.due_with(true, *f, false, true)), Some(MIN_FRAMES_TASK));
        let mut p = Pacer::default();
        assert_eq!((1..=200).find(|f| p.due_with(true, *f, false, false)), Some(MIN_FRAMES));
    }

    #[test]
    fn recent_action_reads_often() {
        assert!(!busy_or_recent() || TASK_RUNNING.load(std::sync::atomic::Ordering::Relaxed));
        acted();
        assert!(busy_or_recent());
    }

    #[test]
    fn a_failed_mic_is_reopened_a_few_times_then_reported() {
        let mut tries = 0;
        let short = Duration::from_secs(1);
        assert!((0..MIC_REOPENS).all(|_| reopen_mic(&mut tries, short)));
        assert!(!reopen_mic(&mut tries, short));
        assert!(reopen_mic(&mut tries, short));
        tries = MIC_REOPENS;
        assert!(reopen_mic(&mut tries, Duration::from_secs(60)), "it had been working: count again");
    }

    #[test]
    fn a_final_reopens_the_sentence_still_being_said() {
        assert_eq!(reopen_after_final(true), Some(VoiceEvent::Hearing));
        assert_eq!(reopen_after_final(false), None);
    }

    #[test]
    fn task_running_reads_often() {
        let mut p = Pacer::default();
        let at: Vec<usize> = (1..=60).filter(|f| p.due_with(true, *f, false, true)).collect();
        assert_eq!(at[0], MIN_FRAMES_TASK);
        assert!(at.windows(2).all(|w| w[1] - w[0] == EVERY_FRAMES_TASK), "{at:?}");
    }

    #[test]
    fn nothing_is_asked_while_silent_or_while_a_reading_is_still_running() {
        let mut p = Pacer::default();
        assert!((1..100).all(|f| !p.due(false, f, false)));
        assert!((50..120).all(|f| !p.due(true, f, true)), "busy thread must not be given more");
    }

    #[test]
    fn stale_interims_are_dropped_but_finals_never_are() {
        let jobs = vec![Job::Interim(vec![1.0]), Job::Interim(vec![2.0]), Job::Final(vec![3.0]), Job::Interim(vec![4.0])];
        assert_eq!(coalesce(jobs), vec![Job::Final(vec![3.0]), Job::Interim(vec![4.0])]);
        assert_eq!(coalesce(vec![Job::Final(vec![1.0]), Job::Final(vec![2.0])]).len(), 2);
    }
}
