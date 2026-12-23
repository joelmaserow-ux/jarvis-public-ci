//! 1.6.38 (FOUNDER-RULE Joel 21 Dec 2026 10:58pm: "It has to be able to differentiate its own voice from my voice"):
//! acoustic echo cancellation. The audio Jarvis plays (the reference) is fed to WebRTC's AEC3 (the pure Rust port in
//! the `sonora` crate) and subtracted from what the microphone hears, so what reaches the speech engine is the
//! person, not Jarvis's own voice coming back from the speakers. The word-level `speech::is_echo` filter stays as the
//! second line, and talking over Jarvis (barge-in) still stops it, now on the person's voice alone.
//! Everything is 16 kHz mono, 10 ms (160 sample) frames.
//! OWNER: audio/aec.rs TEST: cargo test --lib aec_

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

use sonora::config::EchoCanceller;
use sonora::{AudioProcessing, Config, StreamConfig};

pub const FRAME: usize = 160;
/// The reference never holds more than this much (about 400 ms): a stalled microphone must not build a lag.
const MAX_REF: usize = 6_400;

fn reference() -> &'static Mutex<VecDeque<i16>> {
    static REF: OnceLock<Mutex<VecDeque<i16>>> = OnceLock::new();
    REF.get_or_init(|| Mutex::new(VecDeque::with_capacity(MAX_REF)))
}

/// Called by whatever plays Jarvis's voice, with the samples (16 kHz mono) it hands to the speakers.
pub fn push_reference(samples: &[i16]) {
    let mut q = reference().lock().unwrap_or_else(|e| e.into_inner());
    q.extend(samples.iter().copied());
    let over = q.len().saturating_sub(MAX_REF);
    if over > 0 {
        q.drain(..over);
    }
}

fn pull_reference(out: &mut [i16]) -> bool {
    let mut q = reference().lock().unwrap_or_else(|e| e.into_inner());
    let mut any = false;
    for slot in out.iter_mut() {
        match q.pop_front() {
            Some(s) => {
                *slot = s;
                any |= s != 0;
            }
            None => *slot = 0,
        }
    }
    any
}

/// On unless `~/.config/jarvis/no-aec` exists (a switch in case a sound card driver misbehaves).
pub fn wanted() -> bool {
    !std::env::var_os("USERPROFILE")
        .map(|h| std::path::PathBuf::from(h).join(".config").join("jarvis").join("no-aec"))
        .is_some_and(|p| p.exists())
}

pub struct Canceller {
    apm: AudioProcessing,
    pending: Vec<i16>,
    /// Energy heard before and after cleaning while Jarvis was speaking: shows up in the log as the echo removed.
    in_e: f64,
    out_e: f64,
    frames: u32,
}

impl Default for Canceller {
    fn default() -> Self {
        Self::new()
    }
}

impl Canceller {
    pub fn new() -> Self {
        let config = Config { echo_canceller: Some(EchoCanceller::default()), ..Default::default() };
        let apm = AudioProcessing::builder()
            .config(config)
            .capture_config(StreamConfig::new(16_000, 1))
            .render_config(StreamConfig::new(16_000, 1))
            .build();
        Self { apm, pending: Vec::with_capacity(FRAME * 2), in_e: 0.0, out_e: 0.0, frames: 0 }
    }

    /// One frame (FRAME samples) of the microphone, with its echo removed.
    fn frame(&mut self, mic: &[i16], out: &mut Vec<i16>) {
        let mut far = [0i16; FRAME];
        let speaking = pull_reference(&mut far);
        let mut far_out = [0i16; FRAME];
        let _ = self.apm.process_render_i16(&far, &mut far_out);
        let mut clean = [0i16; FRAME];
        if self.apm.process_capture_i16(mic, &mut clean).is_err() {
            clean.copy_from_slice(mic);
        }
        if speaking {
            self.in_e += mic.iter().map(|&s| f64::from(s) * f64::from(s)).sum::<f64>();
            self.out_e += clean.iter().map(|&s| f64::from(s) * f64::from(s)).sum::<f64>();
            self.frames += 1;
            if self.frames == 200 {
                let db = 10.0 * ((self.in_e + 1.0) / (self.out_e + 1.0)).log10();
                tracing::info!("aec: while Jarvis spoke, 2 s of mic cleaned by {db:.1} dB");
                self.in_e = 0.0;
                self.out_e = 0.0;
                self.frames = 0;
            }
        }
        out.extend_from_slice(&clean);
    }

    /// Any number of microphone samples in, the same number of cleaned samples out (in 10 ms steps; the remainder
    /// waits for the next call, so the output is at most one frame behind).
    pub fn process(&mut self, mic: &[i16]) -> Vec<i16> {
        self.pending.extend_from_slice(mic);
        let mut out = Vec::with_capacity(self.pending.len());
        let mut start = 0;
        while self.pending.len() - start >= FRAME {
            let frame: Vec<i16> = self.pending[start..start + FRAME].to_vec();
            self.frame(&frame, &mut out);
            start += FRAME;
        }
        self.pending.drain(..start);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A voice-like signal: moving tones plus shaped noise (a fixed-seed generator), with a syllable-rate envelope,
    /// so it is broadband like speech and the canceller has something to learn from.
    fn voice(n: usize, seed: f32) -> Vec<i16> {
        let mut state: u32 = 12_345 + (seed * 1_000.0) as u32;
        let mut lp = 0.0f32;
        (0..n)
            .map(|i| {
                let t = i as f32 / 16_000.0;
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let white = (state >> 8) as f32 / 8_388_608.0 - 1.0;
                lp = 0.7 * lp + 0.3 * white;
                let a = (t * 2.0 * std::f32::consts::PI * (180.0 + 40.0 * (t * 3.0 + seed).sin())).sin();
                let b = (t * 2.0 * std::f32::consts::PI * (520.0 + 90.0 * (t * 5.0 + seed).sin())).sin();
                let env = 0.55 + 0.45 * (t * 7.0 + seed).sin();
                ((a * 0.35 + b * 0.2 + lp * 0.9) * 7_000.0 * env) as i16
            })
            .collect()
    }

    fn rms(x: &[i16]) -> f64 {
        (x.iter().map(|&s| f64::from(s) * f64::from(s)).sum::<f64>() / x.len().max(1) as f64).sqrt()
    }

    /// The reference is one shared queue (like the speakers), so these tests take turns.
    fn drain_reference() -> std::sync::MutexGuard<'static, ()> {
        static TURN: Mutex<()> = Mutex::new(());
        let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let mut sink = [0i16; MAX_REF];
        pull_reference(&mut sink);
        turn
    }

    /// Jarvis's own voice comes back through a speaker-to-mic path (80 ms delay, 40% level, a little room tail):
    /// the canceller must take most of it out. FIX-CLASS own-voice-heard-as-the-person (Joel 21 Dec 2026).
    #[test]
    fn aec_removes_own_voice_coming_back() {
        let _turn = drain_reference();
        let secs = 8;
        let n = 16_000 * secs;
        let played = voice(n, 1.0);
        let delay = 1_280; // 80 ms
        let mut heard: Vec<i16> = vec![0; n];
        for i in 0..n {
            let d1 = if i >= delay { played[i - delay] as f32 } else { 0.0 };
            let d2 = if i >= delay + 240 { played[i - delay - 240] as f32 } else { 0.0 };
            heard[i] = (d1 * 0.4 + d2 * 0.1) as i16;
        }
        let mut c = Canceller::new();
        let mut cleaned = Vec::new();
        for (p, h) in played.chunks(320).zip(heard.chunks(320)) {
            push_reference(p);
            cleaned.extend(c.process(h));
        }
        // Judge the last 3 seconds, after it has adapted.
        let from = 16_000 * (secs - 3);
        let before = rms(&heard[from..]);
        let after = rms(&cleaned[from..]);
        let db = 20.0 * (before / after.max(1.0)).log10();
        assert!(db >= 15.0, "echo only cut by {db:.1} dB (before {before:.0}, after {after:.0})");
    }

    /// The person talking while Jarvis speaks must still get through (barge-in), not be cancelled with the echo.
    #[test]
    fn aec_keeps_the_person_talking_over_jarvis() {
        let _turn = drain_reference();
        let secs = 10;
        let n = 16_000 * secs;
        let played = voice(n, 1.0);
        let person = voice(n, 7.5).iter().map(|&s| (f32::from(s) * 0.8) as i16).collect::<Vec<_>>();
        let delay = 1_280;
        let mut heard: Vec<i16> = vec![0; n];
        for i in 0..n {
            let echo = if i >= delay { played[i - delay] as f32 * 0.4 } else { 0.0 };
            // The person joins in for the last 4 seconds.
            let p = if i >= 16_000 * 6 { f32::from(person[i]) } else { 0.0 };
            heard[i] = (echo + p).clamp(-32_000.0, 32_000.0) as i16;
        }
        let mut c = Canceller::new();
        let mut cleaned = Vec::new();
        for (p, h) in played.chunks(320).zip(heard.chunks(320)) {
            push_reference(p);
            cleaned.extend(c.process(h));
        }
        let from = 16_000 * 7;
        let kept = rms(&cleaned[from..]);
        let said = rms(&person[from..]);
        assert!(kept >= said * 0.35, "person's voice cut to {kept:.0} of {said:.0}");
    }

    /// The microphone callback runs on the audio thread, so the canceller must be Send.
    #[test]
    fn aec_canceller_can_move_to_the_audio_thread() {
        fn send<T: Send + 'static>() {}
        send::<Canceller>();
    }

    #[test]
    fn aec_silence_in_silence_out_and_length_kept() {
        let _turn = drain_reference();
        let mut c = Canceller::new();
        let out = c.process(&vec![0i16; 320]);
        assert_eq!(out.len(), 320);
        let more = c.process(&vec![0i16; 100]);
        assert_eq!(more.len(), 0);
        let rest = c.process(&vec![0i16; 60]);
        assert_eq!(rest.len(), 160);
        assert!(out.iter().all(|&s| s == 0));
    }
}
