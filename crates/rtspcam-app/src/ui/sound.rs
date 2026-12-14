//! The sound of the camera on show: a worker thread listens to the camera's [`AudioTap`]
//! (the sound its video session carries, `rtspcam_pipeline::audio`) and plays it on the output
//! device (`rtspcam-audio`). The UI thread only starts and drops [`Listener`]s and reads what
//! they report.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rtspcam_pipeline::AudioTap;
use uuid::Uuid;

/// What a [`Listener`] is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SoundState {
    Connecting,
    /// Playing; the text is the format ("G.711 A-law · 8 kHz · mono").
    #[cfg_attr(not(feature = "sound"), allow(dead_code))]
    Playing(String),
    /// Not playing, and why. `retrying` while it keeps trying by itself.
    Failed {
        text: String,
        retrying: bool,
    },
}

struct Shared {
    state: Mutex<SoundState>,
    /// 0 to 100.
    volume: AtomicU32,
    /// How loud the sound is now, 0.0 to 1.0, as `f32` bits.
    level: AtomicU32,
}

impl Shared {
    fn set(&self, state: SoundState) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = state;
    }
}

/// Plays one camera's sound until dropped.
pub(crate) struct Listener {
    /// The camera.
    pub(crate) id: Uuid,
    /// The tap it listens to; the camera getting another one means starting again.
    pub(crate) tap: AudioTap,
    /// The output device it was started with.
    pub(crate) output: String,
    shared: Arc<Shared>,
    /// Dropping it stops the worker.
    _stop: tokio::sync::oneshot::Sender<()>,
}

impl Listener {
    /// Starts playing `tap`'s sound on output device `output` (empty: the system's default).
    pub(crate) fn start(
        runtime: tokio::runtime::Handle,
        id: Uuid,
        tap: AudioTap,
        output: &str,
        volume: u8,
    ) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(SoundState::Connecting),
            volume: AtomicU32::new(u32::from(volume)),
            level: AtomicU32::new(0),
        });
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let worker = shared.clone();
        let device = output.to_owned();
        let source = tap.clone();
        let spawned = std::thread::Builder::new()
            .name("camera-sound".into())
            .spawn(move || imp::run(&runtime, &source, &device, &worker, stopped));
        if let Err(e) = spawned {
            shared.set(SoundState::Failed {
                text: format!("Could not start the sound: {e}"),
                retrying: false,
            });
        }
        Self {
            id,
            tap,
            output: output.to_owned(),
            shared,
            _stop: stop,
        }
    }

    pub(crate) fn state(&self) -> SoundState {
        self.shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn set_volume(&self, volume: u8) {
        self.shared
            .volume
            .store(u32::from(volume), Ordering::Relaxed);
    }

    /// How loud the sound is now, 0.0 to 1.0.
    pub(crate) fn level(&self) -> f32 {
        f32::from_bits(self.shared.level.load(Ordering::Relaxed))
    }
}

/// The gain for a volume of 0 to 100: squared, so the slider feels even.
#[cfg_attr(not(feature = "sound"), allow(dead_code))]
fn gain(volume: u32) -> f32 {
    let v = volume.min(100) as f32 / 100.0;
    v * v
}

/// A peak in dBFS as a meter position: -48 dB and below is 0, full scale is 1.
#[cfg_attr(not(feature = "sound"), allow(dead_code))]
fn meter(peak_db: f32) -> f32 {
    ((peak_db + 48.0) / 48.0).clamp(0.0, 1.0)
}

#[cfg(feature = "sound")]
mod imp {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use rtspcam_audio::{BlockQueue, Converter, DEFAULT_DEVICE, Level, Playback};
    use rtspcam_pipeline::{AudioTap, TapState};
    use tokio::sync::broadcast::error::RecvError;

    use super::{Shared, SoundState, gain, meter};

    /// The most sound waiting to be played. Above it the oldest is dropped, so what is heard
    /// stays close to live.
    const LAG_LIMIT: Duration = Duration::from_millis(300);

    pub(super) fn run(
        runtime: &tokio::runtime::Handle,
        tap: &AudioTap,
        output: &str,
        shared: &Arc<Shared>,
        stopped: tokio::sync::oneshot::Receiver<()>,
    ) {
        let queue = Arc::new(BlockQueue::new(LAG_LIMIT));
        let device = if output.is_empty() {
            DEFAULT_DEVICE
        } else {
            output
        };
        // The output stays on this thread (it can't move between threads on every OS).
        let _playback = match Playback::open(device, queue.clone(), |e| {
            tracing::warn!(error = %e, "camera sound: output error");
        }) {
            Ok(playback) => playback,
            Err(e) => {
                tracing::warn!(error = %e, "camera sound: no output device");
                shared.set(SoundState::Failed {
                    text: format!("Can't play sound on this computer: {e}"),
                    retrying: false,
                });
                return;
            }
        };
        runtime.block_on(async {
            tokio::select! {
                // Fires when the listener is dropped.
                _ = stopped => {}
                () = play(tap, &queue, shared) => {}
            }
        });
        tracing::debug!("camera sound stopped");
    }

    /// Plays what the camera's sessions put on the tap, across reconnects, until the camera
    /// is gone.
    async fn play(tap: &AudioTap, queue: &BlockQueue, shared: &Shared) {
        let mut state = tap.state();
        let mut packets = tap.listen();
        let mut converter: Option<(rtspcam_pipeline::AudioInfo, Converter)> = None;
        let mut heard = false;
        loop {
            let now = state.borrow_and_update().clone();
            shared.level.store(0, Ordering::Relaxed);
            shared.set(match &now {
                TapState::Waiting => SoundState::Connecting,
                TapState::Playing(info) => SoundState::Playing(info.to_string()),
                TapState::Missing(why) => {
                    tracing::info!(%why, hint = why.hint(), "camera sound: not available");
                    let mut text = why.to_string();
                    if let Some(first) = text.get(..1) {
                        text = first.to_uppercase() + &text[1..];
                    }
                    SoundState::Failed {
                        text: format!("{text}."),
                        retrying: false,
                    }
                }
                TapState::Refused(error) => {
                    tracing::info!(%error, "camera sound: the camera refused it");
                    SoundState::Failed {
                        text: format!("The camera would not send its sound: {error}"),
                        retrying: false,
                    }
                }
            });
            if let TapState::Playing(info) = &now {
                tracing::info!(format = %info, "camera sound: listening");
                heard = false;
            }
            loop {
                tokio::select! {
                    changed = state.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        break;
                    }
                    packet = packets.recv() => {
                        let packet = match packet {
                            Ok(packet) => packet,
                            // Fell behind: the tap dropped the oldest sound.
                            Err(RecvError::Lagged(_)) => continue,
                            Err(RecvError::Closed) => return,
                        };
                        if converter.as_ref().is_none_or(|(info, _)| *info != packet.info) {
                            let info = packet.info;
                            match Converter::new(info.sample_rate, usize::from(info.channels)) {
                                Ok(c) => converter = Some((info, c)),
                                Err(e) => {
                                    tracing::warn!(format = %info, error = %e, "camera sound: can't convert");
                                    shared.set(SoundState::Failed {
                                        text: format!("Can't play this camera's sound ({info}): {e}"),
                                        retrying: false,
                                    });
                                    converter = None;
                                    continue;
                                }
                            }
                        }
                        let Some((_, converter)) = converter.as_mut() else { continue };
                        if !heard {
                            heard = true;
                            tracing::info!(samples = packet.samples.len(), "camera sound: first sound arrived");
                        }
                        let gain = gain(shared.volume.load(Ordering::Relaxed));
                        let samples: Vec<f32> = packet.samples.iter().map(|s| s * gain).collect();
                        let level = meter(Level::of_samples(&samples).peak_db);
                        shared.level.store(level.to_bits(), Ordering::Relaxed);
                        converter.push(&samples, |block| queue.push(block));
                    }
                }
            }
        }
    }
}

#[cfg(not(feature = "sound"))]
mod imp {
    use std::sync::Arc;

    use rtspcam_pipeline::AudioTap;

    use super::{Shared, SoundState};

    pub(super) fn run(
        _runtime: &tokio::runtime::Handle,
        _tap: &AudioTap,
        _output: &str,
        shared: &Arc<Shared>,
        _stopped: tokio::sync::oneshot::Receiver<()>,
    ) {
        shared.set(SoundState::Failed {
            text: "This build of RTSP Cam has no sound.".to_owned(),
            retrying: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_and_meter_scales() {
        assert_eq!(gain(0), 0.0);
        assert_eq!(gain(100), 1.0);
        assert_eq!(gain(250), 1.0);
        assert!((gain(50) - 0.25).abs() < 1e-6);
        assert_eq!(meter(-90.0), 0.0);
        assert_eq!(meter(0.0), 1.0);
        assert!((meter(-24.0) - 0.5).abs() < 1e-6);
    }
}
