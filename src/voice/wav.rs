//! Minimal WAV reader for the CI self-test: PCM 16-bit or 32-bit float, any channel count and
//! rate, returned as 16 kHz mono f32.

use super::resample::{Resampler, to_mono};

fn u16le(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32le(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

pub fn parse_16k_mono(bytes: &[u8]) -> Result<Vec<f32>, String> {
    if bytes.get(0..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
        return Err("not a RIFF/WAVE file".into());
    }
    let mut at = 12;
    let (mut format, mut channels, mut rate, mut bits) = (0u16, 0u16, 0u32, 0u16);
    let mut data: Option<&[u8]> = None;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = u32le(bytes, at + 4).ok_or("truncated chunk")? as usize;
        let body = at + 8;
        let end = body.saturating_add(size).min(bytes.len());
        match id {
            b"fmt " => {
                format = u16le(bytes, body).ok_or("short fmt")?;
                channels = u16le(bytes, body + 2).ok_or("short fmt")?;
                rate = u32le(bytes, body + 4).ok_or("short fmt")?;
                bits = u16le(bytes, body + 14).ok_or("short fmt")?;
                if format == 0xFFFE {
                    // WAVE_FORMAT_EXTENSIBLE: the real format tag is the first two bytes of the sub-format.
                    format = u16le(bytes, body + 24).ok_or("short fmt")?;
                }
            }
            b"data" => data = Some(&bytes[body..end]),
            _ => {}
        }
        at = body + size + (size & 1);
    }
    let data = data.ok_or("no data chunk")?;
    if channels == 0 || rate == 0 {
        return Err("no fmt chunk".into());
    }
    let samples: Vec<f32> = match (format, bits) {
        (1, 16) => data
            .chunks_exact(2)
            .map(|c| f32::from(i16::from_le_bytes([c[0], c[1]])) / 32768.0)
            .collect(),
        (3, 32) => data
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect(),
        _ => return Err(format!("unsupported WAV format {format} / {bits} bit")),
    };
    let mono = to_mono(&samples, channels as usize);
    Ok(Resampler::new(rate, 16_000).process(&mono))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut out = Vec::new();
        out.extend(b"RIFF");
        out.extend((36 + data.len() as u32).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(channels.to_le_bytes());
        out.extend(rate.to_le_bytes());
        out.extend((rate * u32::from(channels) * 2).to_le_bytes());
        out.extend((channels * 2).to_le_bytes());
        out.extend(16u16.to_le_bytes());
        out.extend(b"data");
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }

    #[test]
    fn reads_16k_mono_unchanged() {
        let f = parse_16k_mono(&wav(16_000, 1, &[0, 16384, -16384])).unwrap();
        assert_eq!(f, vec![0.0, 0.5, -0.5]);
    }

    #[test]
    fn resamples_and_mixes_down() {
        let stereo: Vec<i16> = (0..4800).flat_map(|_| [8192i16, 8192]).collect();
        let f = parse_16k_mono(&wav(48_000, 2, &stereo)).unwrap();
        assert_eq!(f.len(), 1600);
        assert!((f[10] - 0.25).abs() < 1e-3);
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_16k_mono(b"hello").is_err());
        assert!(parse_16k_mono(&wav(16_000, 1, &[])[..30]).is_err());
    }
}
