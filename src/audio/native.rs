//! CoreAudio and WASAPI use the device's native format. Conversion keeps the
//! model interface mono, signed, and independent of the hardware clock.

use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use cpal::{
    Device, FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use tokio::sync::watch;

use super::{rate::Converter, *};

#[derive(Default)]
pub(super) struct CpalAudio {
    output: Mutex<Output>,
}

#[derive(Default)]
struct Output {
    generation: u64,
    player: Option<Player>,
}

impl Output {
    /// The player to use. One whose stream failed (headphones unplugged, default output changed) is replaced.
    fn open_player(&mut self) -> Result<&Player, AudioError> {
        if self.player.as_ref().is_some_and(|p| super::stream_dead(p.error.borrow().as_deref(), p.tx.is_closed())) {
            self.player = None;
        }
        if self.player.is_none() {
            self.player = Some(Player::open()?);
        }
        Ok(self.player.as_ref().unwrap())
    }
}

struct Player {
    stream: Stream,
    tx: mpsc::Sender<Pcm>,
    error: watch::Receiver<Option<String>>,
    progress: Arc<Progress>,
}

#[derive(Default)]
struct Progress {
    packets: AtomicUsize,
    drain_ns: AtomicU64,
}

fn unavailable(error: impl ToString) -> AudioError {
    AudioError::Unavailable(error.to_string())
}

// Both directions use the device's advertised sample format and layout.
macro_rules! build_stream {
    ($build:ident, $device:expr, $supported:expr, $($arg:expr),+) => {{
        let supported = $supported.map_err(unavailable)?;
        let config = supported.config();
        match supported.sample_format() {
            SampleFormat::F32 => $build::<f32>($device, config, $($arg),+),
            SampleFormat::F64 => $build::<f64>($device, config, $($arg),+),
            SampleFormat::I16 => $build::<i16>($device, config, $($arg),+),
            SampleFormat::I24 => $build::<cpal::I24>($device, config, $($arg),+),
            SampleFormat::I32 => $build::<i32>($device, config, $($arg),+),
            SampleFormat::U16 => $build::<u16>($device, config, $($arg),+),
            other => return Err(unavailable(other)),
        }.map_err(unavailable)?
    }};
}

impl AudioBackend for CpalAudio {
    fn capture_16k(&self) -> BoxStream<'static, Result<Pcm, AudioError>> {
        let (tx, rx) = mpsc::channel(QUEUE_DEPTH);
        tokio::spawn(async move {
            let (failed, mut errors) = mpsc::channel(1);
            let error = match microphone(tx.clone(), failed) {
                Err(error) => error,
                Ok(_stream) => tokio::select! {
                    _ = tx.closed() => return,
                    Some(error) = errors.recv() => error,
                },
            };
            let _ = tx.send(Err(error)).await;
        });
        capture_stream(rx)
    }

    fn play_24k(&self, pcm: Pcm) -> BoxFuture<'_, Result<(), AudioError>> {
        let generation = self.output.lock().unwrap().generation;
        Box::pin(async move {
            let (tx, progress, mut error) = {
                let mut output = self.output.lock().unwrap();
                if pcm.is_empty() || generation != output.generation {
                    return Ok(());
                }
                let player = output.open_player()?;
                (
                    player.tx.clone(),
                    player.progress.clone(),
                    player.error.clone(),
                )
            };
            for packet in pcm.chunks(480) {
                tokio::select! {
                    biased;
                    failure = error.wait_for(Option::is_some) => {
                        // The error sender and data receiver close together on flush.
                        return match failure {
                            Ok(message) => Err(AudioError::Playback(message.clone().unwrap())),
                            Err(_) => Ok(()),
                        };
                    }
                    slot = tx.reserve() => {
                        let Ok(slot) = slot else { return Ok(()) };
                        progress.packets.fetch_add(1, Ordering::Release);
                        slot.send(packet.to_vec());
                    }
                }
            }
            Ok(())
        })
    }

    fn flush_playback(&self) -> BoxFuture<'_, Result<(), AudioError>> {
        Box::pin(async {
            let mut output = self.output.lock().unwrap();
            output.generation += 1;
            // Destroy the stream, including callback-local samples, device
            // buffers and the receiver awaited by any blocked producers.
            output.player = None;
            Ok(())
        })
    }

    fn is_playing(&self) -> bool {
        self.output
            .lock()
            .unwrap()
            .player
            .as_ref()
            .is_some_and(|player| {
                player.error.borrow().is_none()
                    && (player.progress.packets.load(Ordering::Acquire) != 0
                        || player.stream.now().as_nanos()
                            < u128::from(player.progress.drain_ns.load(Ordering::Acquire)))
            })
    }
}

/// 1.6.38: Jarvis's own voice is played from Rust (not a separate process) so the audio is known to the echo
/// canceller. One shared output; `stop_speaker` cuts it off at once.
static SPEAKER: std::sync::OnceLock<CpalAudio> = std::sync::OnceLock::new();

impl CpalAudio {
    /// Play 24 kHz mono and wait until it has been heard, or `cancel()` says stop (then the output is flushed).
    fn play_wait(&self, pcm: &[i16], cancel: &dyn Fn() -> bool) -> Result<(), AudioError> {
        let generation = self.output.lock().unwrap().generation;
        let (tx, progress, error) = {
            let mut output = self.output.lock().unwrap();
            let p = output.open_player()?;
            (p.tx.clone(), p.progress.clone(), p.error.clone())
        };
        // The device went part way: nothing drains the stream any more, so say so (the Windows voice finishes).
        let lost = || -> Result<(), AudioError> {
            let failed = error.borrow().clone();
            match failed {
                Some(message) => {
                    self.output.lock().unwrap().player = None;
                    Err(AudioError::Playback(message))
                }
                None => Ok(()),
            }
        };
        for packet in pcm.chunks(480) {
            loop {
                if cancel() || self.output.lock().unwrap().generation != generation {
                    return Ok(());
                }
                lost()?;
                match tx.try_reserve() {
                    Ok(slot) => {
                        progress.packets.fetch_add(1, Ordering::Release);
                        slot.send(packet.to_vec());
                        break;
                    }
                    Err(mpsc::error::TrySendError::Full(())) => std::thread::sleep(Duration::from_millis(5)),
                    Err(_) => return Ok(()),
                }
            }
        }
        while self.is_playing() {
            if cancel() || self.output.lock().unwrap().generation != generation {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        lost()
    }

    fn flush_now(&self) {
        let mut output = self.output.lock().unwrap();
        output.generation += 1;
        output.player = None;
    }
}

pub(super) fn speaker_play(pcm_24k: &[i16], cancel: &dyn Fn() -> bool) -> Result<(), AudioError> {
    SPEAKER.get_or_init(CpalAudio::default).play_wait(pcm_24k, cancel)
}

pub(super) fn speaker_stop() {
    if let Some(s) = SPEAKER.get() {
        s.flush_now();
    }
}

fn microphone(
    tx: mpsc::Sender<Result<Pcm, AudioError>>,
    failed: mpsc::Sender<AudioError>,
) -> Result<Stream, AudioError> {
    let device = cpal::default_host()
        .default_input_device()
        .ok_or_else(|| unavailable(std::io::ErrorKind::NotFound))?;
    let stream = build_stream!(input, &device, device.default_input_config(), tx, failed);
    stream.play().map_err(unavailable)?;
    Ok(stream)
}

fn input<T: SizedSample>(
    device: &Device,
    config: StreamConfig,
    tx: mpsc::Sender<Result<Pcm, AudioError>>,
    failed: mpsc::Sender<AudioError>,
) -> Result<Stream, cpal::Error>
where
    f32: FromSample<T>,
{
    let mut resample = Converter::new(config.sample_rate, 16_000);
    let mut packet = Vec::with_capacity(CAPTURE_SAMPLES);
    let channels = usize::from(config.channels);
    // 1.6.38 FIX-CLASS own-voice-heard-as-the-person: the mic is cleaned of Jarvis's own voice (the audio it played).
    let mut canceller = super::aec::wanted().then(super::aec::Canceller::new);
    device.build_input_stream(
        config,
        move |data: &[T], _| {
            for frame in data.chunks_exact(channels) {
                let mono =
                    frame.iter().map(|&s| f32::from_sample(s)).sum::<f32>() / channels as f32;
                resample.push(mono, |sample| {
                    packet.push(i16::from_sample(sample));
                    if packet.len() == CAPTURE_SAMPLES {
                        // Never block the hardware callback on a slow consumer.
                        let complete =
                            std::mem::replace(&mut packet, Vec::with_capacity(CAPTURE_SAMPLES));
                        let complete = match canceller.as_mut() {
                            Some(c) => c.process(&complete),
                            None => complete,
                        };
                        let _ = tx.try_send(Ok(complete));
                    }
                });
            }
        },
        move |error| report_capture_error(error, &failed),
        None,
    )
}

fn report_capture_error(error: cpal::Error, failed: &mpsc::Sender<AudioError>) {
    if error.kind() == cpal::ErrorKind::Xrun {
        tracing::debug!("Ignoring transient audio capture xrun: {error}");
        return;
    }
    let _ = failed.try_send(AudioError::Capture(error.to_string()));
}

impl Player {
    fn open() -> Result<Self, AudioError> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or_else(|| unavailable(std::io::ErrorKind::NotFound))?;
        let (tx, rx) = mpsc::channel(QUEUE_DEPTH);
        let (failed, error) = watch::channel(None);
        let progress = Arc::new(Progress::default());
        let stream = build_stream!(
            output,
            &device,
            device.default_output_config(),
            rx,
            failed,
            progress.clone()
        );
        stream.play().map_err(unavailable)?;
        Ok(Self {
            stream,
            tx,
            error,
            progress,
        })
    }
}

fn output<T: SizedSample + FromSample<f32>>(
    device: &Device,
    config: StreamConfig,
    mut rx: mpsc::Receiver<Pcm>,
    failed: watch::Sender<Option<String>>,
    progress: Arc<Progress>,
) -> Result<Stream, cpal::Error> {
    let mut resample = Converter::new(24_000, config.sample_rate);
    let mut samples = VecDeque::with_capacity(config.sample_rate.div_ceil(50) as usize);
    // 1.6.38: what goes to the speakers is also handed (at 16 kHz) to the echo canceller as its reference.
    let mut to_ref = Converter::new(config.sample_rate, 16_000);
    let mut reference: Vec<i16> = Vec::with_capacity(512);
    device.build_output_stream(
        config,
        move |data: &mut [T], info| {
            let mut played = 0;
            let mut completed = 0;
            // CPAL pre-fills the remainder with silence on underrun.
            'frames: for frame in data.chunks_exact_mut(usize::from(config.channels)) {
                while samples.is_empty() {
                    let Ok(packet) = rx.try_recv() else {
                        break 'frames;
                    };
                    for sample in packet {
                        resample.push(f32::from_sample(sample), |s| samples.push_back(s));
                    }
                    if samples.is_empty() {
                        completed += 1;
                    }
                }
                let value = samples.pop_front().unwrap();
                frame.fill(T::from_sample(value));
                to_ref.push(value, |r| reference.push(i16::from_sample(r)));
                played += 1;
                if samples.is_empty() {
                    completed += 1;
                }
            }
            if !reference.is_empty() {
                super::aec::push_reference(&reference);
                reference.clear();
            }
            if played > 0 {
                let duration =
                    Duration::from_secs_f64(f64::from(played) / f64::from(config.sample_rate));
                let end = info.timestamp().playback + duration;
                progress
                    .drain_ns
                    .store(end.as_nanos() as u64, Ordering::Release);
            }
            if completed > 0 {
                progress.packets.fetch_sub(completed, Ordering::Release);
            }
        },
        move |error| {
            // An underrun is a momentary gap, not a lost device (as on the capture side).
            if error.kind() != cpal::ErrorKind::Xrun {
                let _ = failed.send(Some(error.to_string()));
            }
        },
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_ignores_xruns_and_reports_device_loss() {
        let (failed, mut errors) = mpsc::channel(1);

        report_capture_error(cpal::ErrorKind::Xrun.into(), &failed);
        assert_eq!(
            errors.try_recv().unwrap_err(),
            mpsc::error::TryRecvError::Empty
        );

        let error = cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable);
        let message = error.to_string();
        report_capture_error(error, &failed);
        assert!(matches!(errors.try_recv(), Ok(AudioError::Capture(error)) if error == message));
    }
}
