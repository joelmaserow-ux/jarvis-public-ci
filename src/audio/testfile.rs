//! A fake microphone for the CI runner (`JARVIS_TEST_AUDIO=<dir>`).
//!
//! While listening is on, the capture stream plays every `*.wav` in the folder, in name order, at real
//! time pace, each with a short silence before it and a sentence-ending pause after it, then renames it
//! to `*.played`. When nothing is waiting it streams silence. Closing the stream (listening off) stops it,
//! so a spoken "dismiss Jarvis" really does end the mic, exactly as with the real device.

use std::{collections::VecDeque, path::PathBuf, time::Duration};

use super::*;
use crate::voice::wav;

pub(super) struct FileAudio {
    dir: PathBuf,
}

impl FileAudio {
    pub(super) fn new(dir: PathBuf) -> Self {
        Self { dir }
    }
}

fn next_clip(dir: &std::path::Path) -> Option<(PathBuf, Vec<i16>)> {
    let mut names: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")))
        .collect();
    names.sort();
    let path = names.into_iter().next()?;
    let bytes = std::fs::read(&path).ok()?;
    let samples = wav::parse_16k_mono(&bytes).ok()?;
    let pcm = samples.iter().map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16).collect();
    Some((path, pcm))
}

impl AudioBackend for FileAudio {
    fn capture_16k(&self) -> BoxStream<'static, Result<Pcm, AudioError>> {
        let (tx, rx) = mpsc::channel(QUEUE_DEPTH);
        let dir = self.dir.clone();
        tokio::spawn(async move {
            let mut pending: VecDeque<i16> = VecDeque::new();
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            loop {
                tick.tick().await;
                if pending.is_empty()
                    && let Some((path, pcm)) = next_clip(&dir)
                {
                    let _ = std::fs::rename(&path, path.with_extension("played"));
                    crate::testhook::log_always("audio_clip", path.file_name().unwrap_or_default().to_string_lossy());
                    pending.extend(std::iter::repeat_n(0i16, 8_000)); // 0.5 s of room before
                    pending.extend(pcm);
                    pending.extend(std::iter::repeat_n(0i16, 32_000)); // 2 s of quiet ends the sentence
                }
                let mut chunk: Vec<i16> = (0..CAPTURE_SAMPLES).map(|_| pending.pop_front().unwrap_or(0)).collect();
                // A real microphone is never exact zeros (engine::SILENT_MIC); JARVIS_TEST_DEAD_MIC=1 plays a blocked one.
                if std::env::var_os("JARVIS_TEST_DEAD_MIC").is_none() && chunk.iter().all(|s| *s == 0) {
                    chunk[0] = 1;
                }
                if tx.send(Ok(chunk)).await.is_err() {
                    return;
                }
            }
        });
        capture_stream(rx)
    }

    fn play_24k(&self, _pcm: Pcm) -> BoxFuture<'_, Result<(), AudioError>> {
        Box::pin(async { Ok(()) })
    }

    fn flush_playback(&self) -> BoxFuture<'_, Result<(), AudioError>> {
        Box::pin(async { Ok(()) })
    }

    fn is_playing(&self) -> bool {
        false
    }
}
