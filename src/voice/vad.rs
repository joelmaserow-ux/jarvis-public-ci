//! Voice activity detection and utterance chunking. Pure, ported from the Python build
//! (app/voice.py Endpointer). Energy based, with a noise floor that is learned only while nobody is
//! talking. Whisper's own no-speech handling drops what slips through.

use std::collections::VecDeque;

use super::silero::Silero;

pub const RATE: usize = 16_000;
/// 30 ms.
pub const FRAME: usize = 480;
/// Keep 300 ms before speech starts, so the first word is not clipped.
pub const PREROLL_FRAMES: usize = 10;
/// 90 ms of speech opens a sentence.
pub const START_FRAMES: usize = 3;
/// Jarvis 1.3.0: after about 210 ms of quiet the sentence so far is read once more at once (a "tail read"),
/// so a complete command can act before the 540 ms close and the final pass.
pub const TAIL_QUIET_FRAMES: usize = 7;
/// 1.6.44 gap a (suite K5, "Jarvis, stop" 1.02 to 1.11 s against the 1 s bar): a one-word "stop" is about 0.4 s of speech, shorter
/// than the 20 frames (0.6 s) a sentence needed before any pause read, so a bare stop waited for the sentence to close (540 ms
/// of quiet) and then the accurate read. While a task runs or Jarvis has just acted or spoken (the only times a stop matters),
/// the pause read starts from 10 frames (0.3 s), so "stop" is read at the first 150 to 210 ms pause. Idle: unchanged (20).
/// OWNER: voice/vad.rs TEST: cargo test --lib short_stop_
pub const TAIL_MIN_FRAMES: usize = 20;
pub const TAIL_MIN_FRAMES_BUSY: usize = 10;

pub fn tail_min_frames(busy: bool) -> usize {
    if busy { TAIL_MIN_FRAMES_BUSY } else { TAIL_MIN_FRAMES }
}

/// With Silero deciding, quiet is a real end of speech (not a dip in loudness), so the tail read fires at ~150 ms.
pub const SILERO_TAIL_QUIET_FRAMES: usize = 5;
/// About 540 ms of quiet closes it.
pub const END_SILENCE_FRAMES: usize = 18;
/// A sentence is cut at 15 s.
pub const MAX_FRAMES: usize = 15 * RATE / FRAME;
/// Jarvis 1.6.9 (Joel 20 Dec 2026: "I told it to send you a specific message ... it sent the first sentence even though
/// I spoke about two paragraphs"): while a message is being dictated ("message Alan saying ..."), a thinking pause does
/// not end it: about 2 s of quiet closes it (1.6.50: a 1.5 s pause plus Silero's lag passed 50 frames), and it is cut at 28 s (the recogniser's 30 s window), not 15 s.
pub const LONG_END_SILENCE_FRAMES: usize = 67;
pub const LONG_MAX_FRAMES: usize = 28 * RATE / FRAME;
/// Set by the controller when the reading so far is a message being dictated; cleared when the sentence closes.
pub static LONG_HOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn hold_long() {
    LONG_HOLD.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Jarvis's reply asks the person something ("What should I say to Alan?"): the answer is held whole.
pub fn reply_asks(reply: &str) -> bool {
    reply.trim_end().trim_end_matches(['"', '\'', ')']).ends_with('?')
}
pub const SILERO_START: f32 = 0.5;
pub const SILERO_STAY: f32 = 0.35;
pub const MIN_SPEECH_SECONDS: f64 = 0.35;

pub fn rms(frame: &[f32]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt()
}

/// Cuts a sample stream of any chunk size into whole 30 ms frames.
#[derive(Default)]
pub struct Framer {
    pending: Vec<f32>,
}

impl Framer {
    pub fn push(&mut self, samples: &[f32]) -> Vec<Vec<f32>> {
        self.pending.extend_from_slice(samples);
        let whole = self.pending.len() / FRAME * FRAME;
        let frames = self.pending[..whole].chunks_exact(FRAME).map(<[f32]>::to_vec).collect();
        self.pending.drain(..whole);
        frames
    }
}

/// A sentence opened and was thrown away as too short (a click, a cough): "Hearing" went out, so an empty result must too.
pub fn dropped_blip(was_talking: bool, talking: bool, sentence: bool) -> bool {
    was_talking && !talking && !sentence
}

pub struct Endpointer {
    floor: f32,
    pre: VecDeque<Vec<f32>>,
    cur: Vec<Vec<f32>>,
    speech_run: usize,
    quiet_run: usize,
    talking: bool,
    last_rms: f32,
    /// Jarvis 1.5.7: Silero decides speech vs not; None = the energy rule above (kill switch or load failure).
    silero: Option<Silero>,
    prob: f32,
    /// Jarvis 1.5.14: frames since the last loud frame by the ENERGY rule, while a sentence is open. Used only to fire
    /// the tail read early (Silero's "not speech" lags ~0.8 s after the last word: K5 1.63 s, K1 4.33 s on 1.5.11).
    /// The sentence still CLOSES on Silero, so a short pause never splits it (1.5.12 closed on energy and broke K3/K4/K7/K11).
    energy_quiet: usize,
    /// One tail read per pause: set when it fires, cleared when speech resumes.
    tail_fired: bool,
    /// Jarvis 1.5.15: Silero's own tail point has been read in this pause. Until it has, an energy-early tail read is
    /// not a second, confirming reading: interims hold, and Silero's tail point reads once more. 1.5.14 K4: a Partial
    /// right after the energy tail repeated "Open Instagram." inside the pause before "actually no", and two equal
    /// readings launched Instagram.
    silero_tail_fired: bool,
    /// 1.6.9: this sentence is a dictated message (see LONG_HOLD).
    pub(crate) long: bool,
}

impl Default for Endpointer {
    fn default() -> Self {
        Self::new()
    }
}

impl Endpointer {
    pub fn new() -> Self {
        Self {
            floor: 0.004,
            pre: VecDeque::new(),
            cur: Vec::new(),
            speech_run: 0,
            quiet_run: 0,
            talking: false,
            last_rms: 0.0,
            silero: None,
            prob: 0.0,
            energy_quiet: 0,
            tail_fired: false,
            silero_tail_fired: false,
            long: false,
        }
    }

    /// The engine's constructor: Silero unless JARVIS_ENERGY_VAD=1 or the model fails to load (then energy).
    pub fn with_best_vad() -> Self {
        let mut ep = Self::new();
        if std::env::var("JARVIS_ENERGY_VAD").map(|v| v == "1").unwrap_or(false) {
            return ep;
        }
        ep.silero = Silero::new();
        ep
    }

    /// True when Silero (not the energy rule) is deciding.
    pub fn uses_silero(&self) -> bool {
        self.silero.is_some()
    }

    /// Quiet frames after which the tail read fires. Silero's "not speech" is trustworthy, so it may be sooner.
    pub fn tail_frames(&self) -> usize {
        if self.silero.is_some() { SILERO_TAIL_QUIET_FRAMES } else { TAIL_QUIET_FRAMES }
    }

    /// Jarvis 1.5.14: true exactly once per pause in an open sentence of 20+ frames, at the first of: 210 ms of
    /// energy quiet (the 1.5.2-1.5.7 rule, which passed K4 and K5) or Silero's own tail point. Reading the sentence
    /// early never closes it; the close stays on Silero.
    pub fn tail_due(&mut self) -> bool {
        if !self.talking || self.silero_tail_fired || self.cur.len() < tail_min_frames(crate::voice::interim::stop_relevant()) {
            return false;
        }
        if self.quiet_run >= self.tail_frames() {
            // Silero's tail point (or the energy rule's, without Silero). 1.5.18: it reads only when the energy point
            // has not already read this pause; a second read of the same words held the one recogniser ~0.5 s and
            // pushed the next words late (1.5.15 K5: Tail("Actually.") twice, the stop 1.26 s after the last word).
            // It still ends the interim hold, so a launch can be confirmed by the next interim once Silero agrees.
            let first = !self.tail_fired;
            self.tail_fired = true;
            self.silero_tail_fired = true;
            return first;
        }
        if !self.tail_fired && self.energy_quiet >= TAIL_QUIET_FRAMES {
            self.tail_fired = true;
            return true;
        }
        false
    }

    /// Jarvis 1.5.15: true between an energy-early tail read and Silero's tail point. Interim readings wait, so a
    /// mid-sentence pause gives one early reading (enough for a Claude task or a stop) but never two equal ones (a launch).
    pub fn hold_interims(&self) -> bool {
        self.talking && self.silero.is_some() && self.tail_fired && !self.silero_tail_fired
    }

    /// True while a sentence is open.
    pub fn talking(&self) -> bool {
        self.talking
    }

    /// The sentence so far (for an interim transcript), or None when nobody is talking.
    pub fn snapshot(&self) -> Option<Vec<f32>> {
        self.talking.then(|| self.cur.concat())
    }

    /// 30 ms frames of quiet since the last loud one, while a sentence is open.
    pub fn quiet_frames(&self) -> usize {
        if self.talking { self.quiet_run } else { 0 }
    }

    /// Frames in the open sentence.
    pub fn buffered_frames(&self) -> usize {
        if self.talking { self.cur.len() } else { 0 }
    }

    /// Loudness of the last frame, for a level meter.
    pub fn level(&self) -> f32 {
        self.last_rms
    }

    /// Feed one 30 ms frame. Returns a finished sentence when the speaker pauses.
    pub fn feed(&mut self, frame: &[f32]) -> Option<Vec<f32>> {
        let level = rms(frame);
        self.last_rms = level;
        let energy_loud = level > (self.floor * 3.0).max(0.006);
        let talking_now = self.talking;
        let loud = match self.silero.as_mut() {
            Some(model) => {
                if let Some(p) = model.push(frame) {
                    self.prob = p;
                }
                // Hysteresis: 0.5 to start, 0.35 to stay.
                self.prob > if talking_now { SILERO_STAY } else { SILERO_START }
            }
            None => energy_loud,
        };
        if !self.talking {
            if !loud {
                // Learn the room's noise level only while nobody is talking.
                self.floor = 0.95 * self.floor + 0.05 * level;
            }
            self.pre.push_back(frame.to_vec());
            if self.pre.len() > PREROLL_FRAMES {
                self.pre.pop_front();
            }
            self.speech_run = if loud { self.speech_run + 1 } else { 0 };
            if self.speech_run >= START_FRAMES {
                self.talking = true;
                self.cur = self.pre.iter().cloned().collect();
                self.quiet_run = 0;
                self.energy_quiet = 0;
                self.tail_fired = false;
                self.silero_tail_fired = false;
            }
            return None;
        }
        self.cur.push(frame.to_vec());
        self.quiet_run = if loud { 0 } else { self.quiet_run + 1 };
        if energy_loud && (loud || self.silero.is_none()) {
            // Speech resumed: the next pause may read the sentence again.
            self.energy_quiet = 0;
            self.tail_fired = false;
            self.silero_tail_fired = false;
        } else {
            self.energy_quiet += 1;
        }
        self.long |= LONG_HOLD.load(std::sync::atomic::Ordering::SeqCst);
        let long = self.long;
        let (end_quiet, max_frames) = if long { (LONG_END_SILENCE_FRAMES, LONG_MAX_FRAMES) } else { (END_SILENCE_FRAMES, MAX_FRAMES) };
        if self.quiet_run >= end_quiet || self.cur.len() >= max_frames {
            LONG_HOLD.store(false, std::sync::atomic::Ordering::SeqCst);
            self.long = false;
            let frames = std::mem::take(&mut self.cur);
            let spoken = frames.len().saturating_sub(self.quiet_run) * FRAME;
            self.talking = false;
            self.speech_run = 0;
            self.quiet_run = 0;
            self.energy_quiet = 0;
            self.tail_fired = false;
            self.silero_tail_fired = false;
            self.pre.clear();
            if (spoken as f64) < RATE as f64 * MIN_SPEECH_SECONDS {
                return None;
            }
            return Some(frames.concat());
        }
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn careful_reply_asks_spots_a_question() {
        assert!(reply_asks("Discord's opening. What should I say to Alan?"));
        assert!(reply_asks("Which one do you mean? "));
        assert!(!reply_asks("Message sent to Alan."));
        assert!(!reply_asks("Bondi Beach is 25 degrees and sunny."));
    }

    #[test]
    fn a_dictated_message_survives_a_thinking_pause() {
        let mut ep = Endpointer::new();
        ep.long = true;
        let mut out = run(&mut ep, 30, END_SILENCE_FRAMES + 10);
        assert!(out.is_empty(), "a 0.8 s pause mid-message must not close it");
        out.extend(run(&mut ep, 30, LONG_END_SILENCE_FRAMES + 1));
        assert_eq!(out.len(), 1, "about 1.5 s of quiet closes it, as one sentence");
        assert!(!ep.long, "the hold ends with the sentence");
    }
    use super::*;

    fn tone(amp: f32) -> Vec<f32> {
        (0..FRAME).map(|i| amp * (i as f32 * 0.3).sin()).collect()
    }

    fn quiet() -> Vec<f32> {
        vec![0.0005; FRAME]
    }

    fn run(ep: &mut Endpointer, loud: usize, silent: usize) -> Vec<Vec<f32>> {
        let mut out = Vec::new();
        for _ in 0..loud {
            out.extend(ep.feed(&tone(0.2)));
        }
        for _ in 0..silent {
            out.extend(ep.feed(&quiet()));
        }
        out
    }

    #[test]
    fn rms_of_known_signals() {
        assert_eq!(rms(&[]), 0.0);
        assert!((rms(&[0.5; 100]) - 0.5).abs() < 1e-6);
        assert!(rms(&tone(0.2)) > 0.1);
    }

    #[test]
    fn silence_alone_never_produces_a_sentence() {
        let mut ep = Endpointer::new();
        assert!(run(&mut ep, 0, 500).is_empty());
        assert!(!ep.talking());
    }

    #[test]
    fn a_sentence_is_returned_after_the_pause_with_preroll() {
        let mut ep = Endpointer::new();
        let _ = run(&mut ep, 0, 30);
        let out = run(&mut ep, 30, END_SILENCE_FRAMES + 2);
        assert_eq!(out.len(), 1);
        // 7 quiet pre-roll + 3 opening + 27 more loud + 18 closing quiet frames
        assert_eq!(out[0].len(), 55 * FRAME);
        assert!(!ep.talking());
    }

    #[test]
    fn a_short_blip_is_rejected() {
        let mut ep = Endpointer::new();
        // 3 loud frames open a sentence, but 0.35 s of speech is required.
        assert!(run(&mut ep, 3, END_SILENCE_FRAMES + 2).is_empty());
        assert!(!ep.talking());
    }

    #[test]
    fn a_dropped_blip_is_reported_once() {
        let mut ep = Endpointer::new();
        let mut blips = 0;
        for i in 0..(3 + END_SILENCE_FRAMES + 5) {
            let was = ep.talking();
            let fed = ep.feed(&if i < 3 { tone(0.2) } else { quiet() });
            blips += usize::from(dropped_blip(was, ep.talking(), fed.is_some()));
        }
        assert_eq!(blips, 1);
        assert!(!dropped_blip(true, false, true), "a real sentence is not a blip");
    }

    #[test]
    fn one_or_two_loud_frames_never_open_a_sentence() {
        let mut ep = Endpointer::new();
        assert!(run(&mut ep, 2, 40).is_empty());
        assert!(!ep.talking());
    }

    #[test]
    fn a_pause_shorter_than_the_end_window_stays_one_sentence() {
        let mut ep = Endpointer::new();
        let mut out = run(&mut ep, 20, END_SILENCE_FRAMES - 3);
        out.extend(run(&mut ep, 20, END_SILENCE_FRAMES + 1));
        assert_eq!(out.len(), 1, "a short pause must not split the sentence");
    }

    #[test]
    fn tail_read_fires_once_per_pause_and_never_closes_the_sentence() {
        let mut ep = Endpointer::new();
        let mut tails = 0;
        let mut out = Vec::new();
        for _ in 0..25 {
            out.extend(ep.feed(&tone(0.2)));
            assert!(!ep.tail_due());
        }
        for i in 0..END_SILENCE_FRAMES - 3 {
            out.extend(ep.feed(&quiet()));
            if ep.tail_due() {
                tails += 1;
                assert_eq!(i + 1, TAIL_QUIET_FRAMES, "tail read at 210 ms of quiet");
            }
        }
        assert_eq!(tails, 1, "one tail read per pause");
        assert!(!ep.hold_interims(), "energy only: nothing to wait for");
        assert!(out.is_empty() && ep.talking(), "the tail read does not close the sentence");
        for _ in 0..10 {
            out.extend(ep.feed(&tone(0.2)));
        }
        for _ in 0..END_SILENCE_FRAMES + 1 {
            out.extend(ep.feed(&quiet()));
            if ep.tail_due() {
                tails += 1;
            }
        }
        assert_eq!(tails, 2, "speech resumed, so the next pause reads again");
        assert_eq!(out.len(), 1, "still one sentence");
    }

    #[test]
    fn short_stop_is_read_at_the_first_pause_only_while_busy() {
        assert_eq!((tail_min_frames(false), tail_min_frames(true)), (20, 10));
        // 0.4 s of speech is 13 frames: under the idle bar, over the busy one.
        let word_frames = 400 / 30;
        assert!(word_frames < tail_min_frames(false) && word_frames >= tail_min_frames(true));
    }

    #[test]
    fn long_speech_is_cut_at_fifteen_seconds() {
        let mut ep = Endpointer::new();
        let out = run(&mut ep, MAX_FRAMES + 5, 0);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].len(), MAX_FRAMES * FRAME);
    }

    #[test]
    fn loud_room_noise_raises_nothing_when_it_is_steady_and_quiet() {
        let mut ep = Endpointer::new();
        for _ in 0..200 {
            assert!(ep.feed(&vec![0.002; FRAME]).is_none());
        }
        assert!(!ep.talking());
    }

    #[test]
    fn silero_is_off_with_the_kill_switch_and_default_new_is_energy() {
        assert!(!Endpointer::new().uses_silero());
        assert_eq!(Endpointer::new().tail_frames(), TAIL_QUIET_FRAMES);
        let on = Endpointer::with_best_vad();
        assert_eq!(on.tail_frames(), if on.uses_silero() { SILERO_TAIL_QUIET_FRAMES } else { TAIL_QUIET_FRAMES });
    }

    #[test]
    fn silero_ignores_a_steady_fan_that_energy_calls_speech() {
        // Loud steady noise: energy VAD opens a sentence, Silero must not.
        let mut noise = 12345u32;
        let mut frames: Vec<Vec<f32>> = Vec::new();
        for _ in 0..200 {
            frames.push(
                (0..FRAME)
                    .map(|_| {
                        noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
                        ((noise >> 8) as f32 / 8388608.0 - 1.0) * 0.08
                    })
                    .collect(),
            );
        }
        let mut energy = Endpointer::new();
        let mut silero = Endpointer::with_best_vad();
        if !silero.uses_silero() {
            return;
        }
        let (mut e_open, mut s_open) = (false, false);
        for f in &frames {
            let _ = energy.feed(f);
            let _ = silero.feed(f);
            e_open |= energy.talking();
            s_open |= silero.talking();
        }
        assert!(e_open, "energy rule should be fooled by loud noise");
        assert!(!s_open, "silero must not open a sentence on noise");
    }

    /// Run by hand: JARVIS_CLIPS=/path/to/clips cargo test -- --ignored --nocapture vad_compare
    #[test]
    #[ignore]
    fn vad_compare() {
        let dir = std::env::var("JARVIS_CLIPS").expect("JARVIS_CLIPS");
        let mut names: Vec<_> = std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "wav")).collect();
        names.sort();
        for path in names {
            let mut samples = vec![0.0f32; 8000];
            samples.extend(super::super::wav::parse_16k_mono(&std::fs::read(&path).unwrap()).unwrap());
            samples.extend(vec![0.0f32; 24000]);
            let mut line = format!("{:44}", path.file_name().unwrap().to_string_lossy().chars().take(44).collect::<String>());
            for (label, mut ep) in [("energy", Endpointer::new()), ("silero", Endpointer::with_best_vad())] {
                let (mut start, mut tail, mut end, mut sentences) = (None, None, None, 0);
                for (i, fr) in samples.chunks_exact(FRAME).enumerate() {
                    let got = ep.feed(fr);
                    if start.is_none() && ep.talking() { start = Some(i); }
                    if tail.is_none() && ep.talking() && ep.quiet_frames() == ep.tail_frames() && ep.buffered_frames() >= 20 { tail = Some(i); }
                    if got.is_some() { sentences += 1; end = Some(i); }
                }
                line += &format!(" | {label} start {:?} tail {:?} end {:?} n={sentences}", start.map(|v| v * 30), tail.map(|v| v * 30), end.map(|v| v * 30));
            }
            println!("{line}");
        }
    }

    #[test]
    fn framer_handles_any_chunk_size() {
        let mut f = Framer::default();
        let mut frames = 0;
        for _ in 0..30 {
            frames += f.push(&vec![0.0; 320]).len();
        }
        assert_eq!(frames, 30 * 320 / FRAME);
        assert_eq!(f.push(&vec![0.0; 0]).len(), 0);
    }
}
