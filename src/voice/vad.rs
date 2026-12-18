//! Voice activity detection and utterance chunking. Pure, ported from the Python build
//! (app/voice.py Endpointer). Energy based, with a noise floor that is learned only while nobody is
//! talking. Whisper's own no-speech handling drops what slips through.

use std::collections::VecDeque;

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
/// About 540 ms of quiet closes it.
pub const END_SILENCE_FRAMES: usize = 18;
/// A sentence is cut at 15 s.
pub const MAX_FRAMES: usize = 15 * RATE / FRAME;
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

pub struct Endpointer {
    floor: f32,
    pre: VecDeque<Vec<f32>>,
    cur: Vec<Vec<f32>>,
    speech_run: usize,
    quiet_run: usize,
    talking: bool,
    last_rms: f32,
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
        }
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
        let loud = level > (self.floor * 3.0).max(0.006);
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
            }
            return None;
        }
        self.cur.push(frame.to_vec());
        self.quiet_run = if loud { 0 } else { self.quiet_run + 1 };
        if self.quiet_run >= END_SILENCE_FRAMES || self.cur.len() >= MAX_FRAMES {
            let frames = std::mem::take(&mut self.cur);
            let spoken = frames.len().saturating_sub(self.quiet_run) * FRAME;
            self.talking = false;
            self.speech_run = 0;
            self.quiet_run = 0;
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
