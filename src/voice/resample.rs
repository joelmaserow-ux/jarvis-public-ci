//! Sample-rate and channel conversion helpers for microphone audio. Pure.

/// Streaming averaging resampler. Measuring both sample periods in integer ticks keeps fractional
/// ratios exact across callbacks, the same way `audio::rate` does.
pub struct Resampler {
    input_hz: u32,
    output_hz: u32,
    remaining: u32,
    sum: f64,
}

impl Resampler {
    pub fn new(input_hz: u32, output_hz: u32) -> Self {
        assert!(input_hz > 0 && output_hz > 0);
        Self { input_hz, output_hz, remaining: input_hz, sum: 0.0 }
    }

    pub fn push(&mut self, value: f32, out: &mut Vec<f32>) {
        let mut ticks = self.output_hz;
        while ticks > 0 {
            let step = self.remaining.min(ticks);
            self.sum += f64::from(value) * f64::from(step);
            self.remaining -= step;
            ticks -= step;
            if self.remaining == 0 {
                out.push((self.sum / f64::from(self.input_hz)) as f32);
                self.sum = 0.0;
                self.remaining = self.input_hz;
            }
        }
    }

    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        let mut out = Vec::with_capacity(input.len() * self.output_hz as usize / self.input_hz as usize + 1);
        for &v in input {
            self.push(v, &mut out);
        }
        out
    }
}

/// Average interleaved channels down to mono.
pub fn to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    interleaved
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() / channels as f32)
        .collect()
}

pub fn i16_to_f32(samples: &[i16]) -> Vec<f32> {
    samples.iter().map(|&s| f32::from(s) / 32768.0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downsamples_48k_to_16k_by_averaging() {
        let mut r = Resampler::new(48_000, 16_000);
        let out = r.process(&[0.0, 0.3, 0.6, 0.9, 0.9, 0.9]);
        assert_eq!(out.len(), 2);
        assert!((out[0] - 0.3).abs() < 1e-6);
        assert!((out[1] - 0.9).abs() < 1e-6);
    }

    #[test]
    fn length_is_exact_across_chunk_boundaries() {
        let mut r = Resampler::new(44_100, 16_000);
        let total: usize = (0..441).map(|_| r.process(&vec![0.1; 100]).len()).sum();
        assert_eq!(total, 16_000);
    }

    #[test]
    fn same_rate_is_identity() {
        let mut r = Resampler::new(16_000, 16_000);
        assert_eq!(r.process(&[0.25, -0.5]), vec![0.25, -0.5]);
    }

    #[test]
    fn stereo_mixes_down() {
        assert_eq!(to_mono(&[1.0, 0.0, 0.5, 0.5], 2), vec![0.5, 0.5]);
        assert_eq!(to_mono(&[0.1, 0.2], 1), vec![0.1, 0.2]);
    }

    #[test]
    fn i16_scales_to_unit_range() {
        let f = i16_to_f32(&[0, 16384, -32768]);
        assert_eq!(f, vec![0.0, 0.5, -1.0]);
    }
}
