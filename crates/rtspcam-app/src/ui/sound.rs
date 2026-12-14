//! The sound of the camera on show: a worker thread opens an audio-only RTSP session to the
//! camera (`rtspcam_pipeline::audio`), decodes it and plays it on the output device
//! (`rtspcam-audio`). The UI thread only starts and drops [`Listener`]s and reads what they
//! report.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rtspcam_pipeline::SourceOptions;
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
    /// What it was started with; a change means starting again.
    pub(crate) source: String,
    shared: Arc<Shared>,
    /// Dropping it stops the worker.
    _stop: tokio::sync::oneshot::Sender<()>,
}

impl Listener {
    /// Starts playing `source`'s sound on output device `output` (empty: the system's default).
    pub(crate) fn start(
        runtime: tokio::runtime::Handle,
        id: Uuid,
        source: SourceOptions,
        output: &str,
        volume: u8,
    ) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(SoundState::Connecting),
            volume: AtomicU32::new(u32::from(volume)),
            level: AtomicU32::new(0),
        });
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let key = fingerprint(&source, output);
        let worker = shared.clone();
        let output = output.to_owned();
        let spawned = std::thread::Builder::new()
            .name("camera-sound".into())
            .spawn(move || imp::run(&runtime, &source, &output, &worker, stopped));
        if let Err(e) = spawned {
            shared.set(SoundState::Failed {
                text: format!("Could not start the sound: {e}"),
                retrying: false,
            });
        }
        Self {
            id,
            source: key,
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

/// What a listener for `source` on `output` is started with, to notice a change. Without the
/// password itself.
pub(crate) fn fingerprint(source: &SourceOptions, output: &str) -> String {
    let user = source.credentials.as_ref().map(|c| c.username.as_str());
    let password = source.credentials.as_ref().map(|c| c.password.len());
    format!(
        "{} {user:?} {password:?} {:?} {output}",
        source.url, source.transport
    )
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
    use rtspcam_pipeline::{AudioSource, AudioSourceError, SourceOptions};

    use super::{Shared, SoundState, gain, meter};

    /// The most sound waiting to be played. Above it the oldest is dropped, so what is heard
    /// stays close to live.
    const LAG_LIMIT: Duration = Duration::from_millis(300);
    /// How long to wait before connecting again after the camera drops the sound.
    const RETRY_AFTER: Duration = Duration::from_secs(3);

    pub(super) fn run(
        runtime: &tokio::runtime::Handle,
        source: &SourceOptions,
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
                () = play(source, &queue, shared) => {}
            }
        });
        tracing::debug!("camera sound stopped");
    }

    /// Plays until the camera turns out to have no sound that can be played; connects again
    /// when the session drops.
    async fn play(source: &SourceOptions, queue: &BlockQueue, shared: &Shared) {
        loop {
            shared.level.store(0, Ordering::Relaxed);
            match session(source, queue, shared).await {
                Ok(()) => shared.set(SoundState::Failed {
                    text: "The camera stopped the sound. Trying again...".to_owned(),
                    retrying: true,
                }),
                Err(AudioSourceError::Rtsp(e)) => {
                    tracing::debug!(error = %e, "camera sound: session failed");
                    shared.set(SoundState::Failed {
                        text: format!("No sound: {e}. Trying again..."),
                        retrying: true,
                    });
                }
                Err(e) => {
                    tracing::info!(error = %e, "camera sound: not available");
                    // The bar has room for a sentence; the hint goes to the log.
                    tracing::debug!(hint = ?e.hint(), "camera sound: hint");
                    let mut text = e.to_string();
                    if let Some(first) = text.get(..1) {
                        text = first.to_uppercase() + &text[1..];
                    }
                    shared.set(SoundState::Failed {
                        text: format!("{text}."),
                        retrying: false,
                    });
                    return;
                }
            }
            shared.level.store(0, Ordering::Relaxed);
            tokio::time::sleep(RETRY_AFTER).await;
        }
    }

    /// One session: `Ok` when the camera ends it.
    async fn session(
        source: &SourceOptions,
        queue: &BlockQueue,
        shared: &Shared,
    ) -> Result<(), AudioSourceError> {
        let mut audio = AudioSource::connect(source).await?;
        let info = audio.info();
        let mut converter = Converter::new(info.sample_rate, usize::from(info.channels))
            .map_err(|e| AudioSourceError::Unsupported(format!("{info}: {e}")))?;
        tracing::info!(format = %info, "camera sound playing");
        shared.set(SoundState::Playing(info.to_string()));
        let mut samples = Vec::new();
        loop {
            samples.clear();
            if !audio.next_samples(&mut samples).await? {
                return Ok(());
            }
            let gain = gain(shared.volume.load(Ordering::Relaxed));
            for s in &mut samples {
                *s *= gain;
            }
            let level = meter(Level::of_samples(&samples).peak_db);
            shared.level.store(level.to_bits(), Ordering::Relaxed);
            converter.push(&samples, |block| queue.push(block));
        }
    }
}

#[cfg(not(feature = "sound"))]
mod imp {
    use std::sync::Arc;

    use rtspcam_pipeline::SourceOptions;

    use super::{Shared, SoundState};

    pub(super) fn run(
        _runtime: &tokio::runtime::Handle,
        _source: &SourceOptions,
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

    #[test]
    fn a_changed_source_is_noticed_without_showing_the_password() {
        let a = SourceOptions::from_url("rtsp://user:secret@cam/stream1").unwrap();
        let b = SourceOptions::from_url("rtsp://user:secret@cam/stream2").unwrap();
        assert_ne!(fingerprint(&a, ""), fingerprint(&b, ""));
        assert_ne!(fingerprint(&a, ""), fingerprint(&a, "output:x"));
        assert_eq!(fingerprint(&a, ""), fingerprint(&a.clone(), ""));
        assert!(!fingerprint(&a, "").contains("secret"));
    }
}
