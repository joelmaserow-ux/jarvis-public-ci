//! Local voice: microphone to text, with nothing leaving the PC.
//!
//! The pure parts (phrase matching, voice activity detection and chunking, resampling, the session
//! controller, WAV parsing, model lookup) build and are unit tested on every platform. The whisper.cpp
//! engine is Windows only.

pub mod controller;
pub mod early;
pub mod interim;
pub mod model;
pub mod phrase;
pub mod polish;
pub mod resample;
pub mod silero;
pub mod vad;
pub mod wav;

#[cfg(target_os = "windows")]
pub mod engine;

/// Events from the speech engine to the app loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoiceEvent {
    /// The speech model is loading (first start takes a few seconds).
    Loading,
    Ready,
    /// Speech was detected and is being transcribed.
    Hearing,
    /// One finished utterance, cleaned up.
    Heard(String),
    /// Whisper's reading of an utterance that is still being spoken (item 3). May change or be cut off.
    Partial(String),
    /// Jarvis 1.4.0: the reading taken at the first short pause (~210 ms): the sentence as the person stopped.
    Tail(String),
    /// A finished utterance whisper itself doubts (it thinks there may be no speech in it).
    Unsure(String),
    /// The microphone could not be opened or stopped delivering sound.
    Mic(String),
    /// The model file is missing or could not be loaded.
    Unavailable(String),
}
