//! Silero VAD v6 (16 kHz), run in plain Rust: no ONNX runtime, no extra crate, no download. The weights
//! (1.2 MB of f32, extracted from silero_vad_v6.onnx, MIT licence) are compiled into the exe. Checked against
//! onnxruntime on real speech: largest difference 9e-7 per chunk.
//! `Silero::push` takes any amount of 16 kHz mono samples and returns the speech probability of the newest
//! whole 512-sample (32 ms) chunk, or None while a chunk is still filling.

const BLOB: &[u8] = include_bytes!("silero16k.f32");
pub const CHUNK: usize = 512;
const CTX: usize = 64;
const HID: usize = 128;

pub struct Silero {
    basis: Vec<f32>,   // 258 x 256
    cw: [Vec<f32>; 4], // conv weights [co][ci][3]
    cb: [Vec<f32>; 4],
    w: Vec<f32>, // lstm input weights 512 x 128 (gate order i, o, f, c)
    r: Vec<f32>, // lstm recurrent weights 512 x 128
    b: Vec<f32>, // 512 (both bias vectors summed)
    dw: Vec<f32>,
    db: f32,
    h: [f32; HID],
    c: [f32; HID],
    ctx: [f32; CTX],
    pending: Vec<f32>,
}

fn sig(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

impl Silero {
    /// None only if the compiled-in weights are the wrong size.
    pub fn new() -> Option<Self> {
        if BLOB.len() % 4 != 0 {
            return None;
        }
        let all: Vec<f32> = BLOB.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        let mut at = 0usize;
        let mut take = |n: usize| -> Option<Vec<f32>> {
            let s = all.get(at..at + n)?.to_vec();
            at += n;
            Some(s)
        };
        let basis = take(258 * 256)?;
        let mut cw: [Vec<f32>; 4] = Default::default();
        let mut cb: [Vec<f32>; 4] = Default::default();
        for (i, (co, ci)) in [(128, 129), (64, 128), (64, 64), (128, 64)].into_iter().enumerate() {
            cw[i] = take(co * ci * 3)?;
            cb[i] = take(co)?;
        }
        let w = take(512 * HID)?;
        let r = take(512 * HID)?;
        let b2 = take(1024)?;
        let b = (0..512).map(|i| b2[i] + b2[512 + i]).collect();
        let dw = take(HID)?;
        let db = take(1)?[0];
        if at != all.len() {
            return None;
        }
        Some(Self { basis, cw, cb, w, r, b, dw, db, h: [0.0; HID], c: [0.0; HID], ctx: [0.0; CTX], pending: Vec::new() })
    }

    pub fn reset(&mut self) {
        self.h = [0.0; HID];
        self.c = [0.0; HID];
        self.ctx = [0.0; CTX];
        self.pending.clear();
    }

    /// Feed samples; returns the probability for the newest whole chunk, if any completed.
    pub fn push(&mut self, samples: &[f32]) -> Option<f32> {
        self.pending.extend_from_slice(samples);
        let mut last = None;
        while self.pending.len() >= CHUNK {
            let chunk: Vec<f32> = self.pending.drain(..CHUNK).collect();
            last = Some(self.chunk(&chunk));
        }
        last
    }

    fn chunk(&mut self, chunk: &[f32]) -> f32 {
        // 64 samples of the previous chunk + this chunk, then 64 reflected samples on the right.
        let mut x = Vec::with_capacity(CTX + CHUNK + CTX);
        x.extend_from_slice(&self.ctx);
        x.extend_from_slice(chunk);
        self.ctx.copy_from_slice(&chunk[CHUNK - CTX..]);
        let n = x.len();
        for j in 0..CTX {
            x.push(x[n - 2 - j]);
        }
        let frames = (x.len() - 256) / 128 + 1;
        let mut cur = vec![0.0f32; 129 * frames];
        for t in 0..frames {
            let seg = &x[t * 128..t * 128 + 256];
            for k in 0..129 {
                let re: f32 = self.basis[k * 256..(k + 1) * 256].iter().zip(seg).map(|(a, b)| a * b).sum();
                let im: f32 = self.basis[(129 + k) * 256..(130 + k) * 256].iter().zip(seg).map(|(a, b)| a * b).sum();
                cur[k * frames + t] = (re * re + im * im).sqrt();
            }
        }
        let mut ci = 129;
        let mut t_in = frames;
        for (i, (co, stride)) in [(128usize, 1usize), (64, 2), (64, 2), (128, 1)].into_iter().enumerate() {
            let t_out = (t_in + 2 - 3) / stride + 1;
            let mut out = vec![0.0f32; co * t_out];
            for o in 0..co {
                for t in 0..t_out {
                    let mut s = self.cb[i][o];
                    for c in 0..ci {
                        for k in 0..3 {
                            let pos = (t * stride + k) as isize - 1;
                            if pos >= 0 && (pos as usize) < t_in {
                                s += self.cw[i][(o * ci + c) * 3 + k] * cur[c * t_in + pos as usize];
                            }
                        }
                    }
                    out[o * t_out + t] = s.max(0.0);
                }
            }
            cur = out;
            ci = co;
            t_in = t_out;
        }
        for t in 0..t_in {
            let mut gates = self.b.clone();
            for (g, gate) in gates.iter_mut().enumerate() {
                let wr = &self.w[g * HID..(g + 1) * HID];
                let rr = &self.r[g * HID..(g + 1) * HID];
                let mut s = 0.0;
                for d in 0..HID {
                    s += wr[d] * cur[d * t_in + t] + rr[d] * self.h[d];
                }
                *gate += s;
            }
            for d in 0..HID {
                let (i, o, f, g) = (sig(gates[d]), sig(gates[HID + d]), sig(gates[2 * HID + d]), gates[3 * HID + d].tanh());
                self.c[d] = f * self.c[d] + i * g;
                self.h[d] = o * self.c[d].tanh();
            }
        }
        let z: f32 = self.dw.iter().zip(&self.h).map(|(w, h)| w * h.max(0.0)).sum::<f32>() + self.db;
        sig(z)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_load_and_silence_is_not_speech() {
        let mut s = Silero::new().expect("weights");
        let mut last = 1.0;
        for _ in 0..10 {
            last = s.push(&vec![0.0; CHUNK]).unwrap();
        }
        assert!(last < 0.1, "silence scored {last}");
    }

    #[test]
    fn chunking_does_not_change_the_answer() {
        let mut s = Silero::new().unwrap();
        let input: Vec<f32> = (0..CHUNK * 3).map(|i| 0.3 * ((i as f32) * 0.05).sin() * ((i as f32) * 0.003).cos()).collect();
        let a = s.push(&input).unwrap();
        s.reset();
        let mut b = None;
        for part in input.chunks(100) {
            b = s.push(part).or(b);
        }
        assert!((a - b.unwrap()).abs() < 1e-6);
    }

    #[test]
    fn partial_chunks_return_none() {
        let mut s = Silero::new().unwrap();
        assert!(s.push(&vec![0.0; 300]).is_none());
        assert!(s.push(&vec![0.0; 300]).is_some());
    }
}
