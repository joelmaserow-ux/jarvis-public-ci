use std::sync::Arc;

use futures::{future::BoxFuture, stream::BoxStream};
use thiserror::Error;
use tokio::sync::mpsc;

#[cfg(target_os = "windows")]
mod native;
#[cfg(any(test, target_os = "windows"))]
mod rate;

pub mod aec;
mod mock;
pub use mock::MockAudio;
mod testfile;

const QUEUE_DEPTH: usize = 8;
const CAPTURE_SAMPLES: usize = 320;

/// An output stream that reported an error, or whose callback is gone, plays nothing more: open a new one.
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
fn stream_dead(error: Option<&str>, closed: bool) -> bool {
    error.is_some() || closed
}

fn capture_stream(
    mut receiver: mpsc::Receiver<Result<Pcm, AudioError>>,
) -> BoxStream<'static, Result<Pcm, AudioError>> {
    Box::pin(futures::stream::poll_fn(move |cx| receiver.poll_recv(cx)))
}

pub use crate::models::Pcm;

/// Open devices lazily, when a capture stream or playback is requested.
pub fn platform_audio() -> Result<Arc<dyn AudioBackend>, AudioError> {
    // CI only: a folder of WAV files stands in for the microphone.
    if let Some(dir) = std::env::var_os("JARVIS_TEST_AUDIO") {
        return Ok(Arc::new(testfile::FileAudio::new(dir.into())));
    }
    #[cfg(target_os = "windows")]
    {
        Ok(Arc::new(native::CpalAudio::default()))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err(AudioError::Unavailable(std::env::consts::OS.into()))
    }
}

pub trait AudioBackend: Send + Sync {
    fn capture_16k(&self) -> BoxStream<'static, Result<Pcm, AudioError>>;
    fn play_24k(&self, pcm: Pcm) -> BoxFuture<'_, Result<(), AudioError>>;
    /// Discard both queued and currently playing samples on interruption.
    fn flush_playback(&self) -> BoxFuture<'_, Result<(), AudioError>>;
    fn is_playing(&self) -> bool;
}

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("Audio unavailable: {0}")]
    Unavailable(String),
    #[error("Audio capture failed: {0}")]
    Capture(String),
    #[error("Audio playback failed: {0}")]
    Playback(String),
}


/// 1.6.38: play Jarvis's own voice (24 kHz mono) through the speaker the echo canceller listens to, and wait until it
/// has played or `cancel` says stop. Windows only; elsewhere it returns at once.
pub fn speak_pcm(pcm_24k: &[i16], cancel: &dyn Fn() -> bool) -> Result<(), AudioError> {
    #[cfg(target_os = "windows")]
    {
        native::speaker_play(pcm_24k, cancel)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (pcm_24k, cancel);
        Ok(())
    }
}

/// Cut off Jarvis's own voice at once (the person talked over it).
pub fn speak_stop() {
    #[cfg(target_os = "windows")]
    native::speaker_stop();
}

#[cfg(test)]
mod tests;
