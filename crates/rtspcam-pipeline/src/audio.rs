//! A camera's sound. It rides on the camera's video session ([`RtspSource`]) instead of a
//! session of its own: the source also sets up the audio stream and hands the decoded sound
//! to an [`AudioTap`], which whoever plays it listens to.
//!
//! An earlier version opened a second, audio-only session per listener. Cameras that serve one
//! session at a time (Tapo ones) hang up on that second session at PLAY, with or without the
//! video stream in it, so the sound now shares the one connection.
//! Should a camera refuse to play with the audio stream set up, the source connects again for
//! the picture alone and the tap says so ([`TapState::Refused`]).
//!
//! G.711 (A-law and µ-law, what almost every camera sends by default) and uncompressed 16-bit
//! sound are decoded here. AAC and the other compressed formats are not: they need a decoder
//! library, and the tap says which format the camera uses.
//!
//! [`RtspSource`]: crate::RtspSource

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{broadcast, watch};

/// Sound formats RTSP Cam can play.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioCodec {
    /// G.711 A-law.
    Pcma,
    /// G.711 µ-law.
    Pcmu,
    /// Uncompressed 16-bit, big-endian.
    L16,
}

impl AudioCodec {
    /// From an SDP `rtpmap` encoding name, as reported by retina (lowercase).
    fn from_encoding(name: &str) -> Option<Self> {
        match name {
            "pcma" => Some(Self::Pcma),
            "pcmu" => Some(Self::Pcmu),
            "l16" => Some(Self::L16),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Pcma => "G.711 A-law",
            Self::Pcmu => "G.711 µ-law",
            Self::L16 => "PCM 16-bit",
        }
    }

    /// Decodes one packet's payload to samples from -1 to 1 (interleaved if stereo).
    pub fn decode(self, data: &[u8], out: &mut Vec<f32>) {
        match self {
            Self::Pcma => out.extend(data.iter().map(|b| f32::from(alaw(*b)) / 32768.0)),
            Self::Pcmu => out.extend(data.iter().map(|b| f32::from(ulaw(*b)) / 32768.0)),
            Self::L16 => out.extend(
                data.as_chunks::<2>()
                    .0
                    .iter()
                    .map(|s| f32::from(i16::from_be_bytes(*s)) / 32768.0),
            ),
        }
    }
}

impl fmt::Display for AudioCodec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// One G.711 A-law byte as a 16-bit sample (ITU-T G.711).
fn alaw(byte: u8) -> i16 {
    let byte = byte ^ 0x55;
    let exponent = (byte >> 4) & 0x07;
    let mantissa = i16::from(byte & 0x0f);
    let magnitude = match exponent {
        0 => (mantissa << 4) + 8,
        e => ((mantissa << 4) + 0x108) << (e - 1),
    };
    if byte & 0x80 != 0 {
        magnitude
    } else {
        -magnitude
    }
}

/// One G.711 µ-law byte as a 16-bit sample (ITU-T G.711).
fn ulaw(byte: u8) -> i16 {
    let byte = !byte;
    let exponent = (byte >> 4) & 0x07;
    let mantissa = i16::from(byte & 0x0f);
    let magnitude = (((mantissa << 3) + 0x84) << exponent) - 0x84;
    if byte & 0x80 != 0 {
        -magnitude
    } else {
        magnitude
    }
}

/// What the camera said about its sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioInfo {
    pub codec: AudioCodec,
    /// Samples per second.
    pub sample_rate: u32,
    pub channels: u16,
}

impl fmt::Display for AudioInfo {
    /// For example `G.711 A-law · 8 kHz · mono`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let khz = f64::from(self.sample_rate) / 1000.0;
        let channels = match self.channels {
            1 => "mono".to_owned(),
            2 => "stereo".to_owned(),
            n => format!("{n} channels"),
        };
        if khz.fract() == 0.0 {
            write!(f, "{} · {khz:.0} kHz · {channels}", self.codec)
        } else {
            write!(f, "{} · {khz:.1} kHz · {channels}", self.codec)
        }
    }
}

/// Why a camera's sound can't be played.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NoSound {
    #[error("this camera sends no sound")]
    NoAudio,
    /// The camera's sound is in a format that isn't decoded (the name, in capitals).
    #[error("the camera's sound format ({0}) can't be played yet")]
    Unsupported(String),
}

impl NoSound {
    /// What to try next.
    pub fn hint(&self) -> &'static str {
        match self {
            Self::NoAudio => "Check that the microphone is on in the camera's own app.",
            Self::Unsupported(_) => "Set the camera's audio to G.711 if it lets you.",
        }
    }
}

/// What a camera's session says about its sound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TapState {
    /// No session is playing (not connected yet, or connecting again).
    Waiting,
    /// The session carries sound in this format.
    Playing(AudioInfo),
    /// The camera has no sound that can be played.
    Missing(NoSound),
    /// The camera would not play with the audio stream set up (the error it gave), so the
    /// session carries the picture alone.
    Refused(String),
}

/// Some decoded sound: samples from -1 to 1, interleaved if stereo.
#[derive(Debug, Clone)]
pub struct AudioPacket {
    pub info: AudioInfo,
    pub samples: Arc<[f32]>,
}

/// Packets kept for a listener that falls behind (about a second of sound at the usual 20 to
/// 40 ms a packet); older ones are dropped.
const TAP_PACKETS: usize = 48;

/// Where a camera's sessions put their sound, and where listeners get it. It outlives the
/// sessions: give the same tap to each reconnect. Cheap to clone.
#[derive(Debug, Clone)]
pub struct AudioTap {
    packets: broadcast::Sender<AudioPacket>,
    state: Arc<watch::Sender<TapState>>,
}

impl Default for AudioTap {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioTap {
    pub fn new() -> Self {
        Self {
            packets: broadcast::Sender::new(TAP_PACKETS),
            state: Arc::new(watch::Sender::new(TapState::Waiting)),
        }
    }

    /// Whether `other` is this same tap (not just one like it).
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.state, &other.state)
    }

    pub fn state(&self) -> watch::Receiver<TapState> {
        self.state.subscribe()
    }

    /// The sound from now on.
    pub fn listen(&self) -> broadcast::Receiver<AudioPacket> {
        self.packets.subscribe()
    }

    /// Whether anybody listens; without listeners the sound isn't even decoded.
    pub(crate) fn has_listeners(&self) -> bool {
        self.packets.receiver_count() > 0
    }

    pub(crate) fn set(&self, state: TapState) {
        self.state.send_if_modified(|current| {
            let changed = *current != state;
            if changed {
                *current = state;
            }
            changed
        });
    }

    pub(crate) fn send(&self, info: AudioInfo, data: &[u8]) {
        let mut samples = Vec::with_capacity(data.len());
        info.codec.decode(data, &mut samples);
        // An error only means the last listener just left.
        let _ = self.packets.send(AudioPacket {
            info,
            samples: samples.into(),
        });
    }
}

/// How long a camera that refused to play with its audio stream set up is not asked again.
/// It is only asked again when its session is being opened anyway.
const REFUSAL_LASTS: Duration = Duration::from_secs(10 * 60);

/// Cameras (host and port) that refused to play with the audio stream set up, and when.
static REFUSED: Mutex<Option<HashMap<String, (Instant, String)>>> = Mutex::new(None);

/// The error `camera` gave when it last refused, while that still counts.
pub(crate) fn refusal(camera: &str) -> Option<String> {
    let mut refused = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
    let map = refused.as_mut()?;
    match map.get(camera) {
        Some((when, error)) if when.elapsed() < REFUSAL_LASTS => Some(error.clone()),
        Some(_) => {
            map.remove(camera);
            None
        }
        None => None,
    }
}

pub(crate) fn remember_refusal(camera: String, error: String) {
    REFUSED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(camera, (Instant::now(), error));
}

/// The first audio stream that can be decoded, from each stream's media, encoding name,
/// clock rate and channel count.
pub(crate) fn pick_audio_stream<'a>(
    streams: impl Iterator<Item = (&'a str, &'a str, u32, Option<u16>)>,
) -> Result<(usize, AudioInfo), NoSound> {
    let mut unsupported = None;
    for (i, (media, encoding, rate, channels)) in streams.enumerate() {
        if media != "audio" {
            continue;
        }
        match AudioCodec::from_encoding(encoding) {
            Some(codec) if rate > 0 => {
                return Ok((
                    i,
                    AudioInfo {
                        codec,
                        sample_rate: rate,
                        channels: channels.unwrap_or(1).max(1),
                    },
                ));
            }
            _ => unsupported = unsupported.or(Some(encoding)),
        }
    }
    Err(match unsupported {
        Some("mpeg4-generic") => NoSound::Unsupported("AAC".to_owned()),
        Some(name) => NoSound::Unsupported(name.to_uppercase()),
        None => NoSound::NoAudio,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g711_matches_the_standard() {
        // Reference values from the ITU-T G.711 tables: silence, the extremes, mid values.
        assert_eq!(alaw(0xd5), 8);
        assert_eq!(alaw(0x55), -8);
        assert_eq!(alaw(0xaa), 32256);
        assert_eq!(alaw(0x2a), -32256);
        assert_eq!(alaw(0x80), 5504);
        assert_eq!(ulaw(0xff), 0);
        assert_eq!(ulaw(0x7f), 0);
        assert_eq!(ulaw(0x80), 32124);
        assert_eq!(ulaw(0x00), -32124);
        assert_eq!(ulaw(0xa0), 7932);
    }

    #[test]
    fn decodes_to_floats() {
        let mut out = Vec::new();
        AudioCodec::Pcmu.decode(&[0xff, 0x80, 0x00], &mut out);
        assert_eq!(out[0], 0.0);
        assert!(out[1] > 0.97 && out[2] < -0.97);
        out.clear();
        AudioCodec::L16.decode(&[0x40, 0x00, 0xc0, 0x00, 0x7f], &mut out);
        assert_eq!(out, [0.5, -0.5], "an odd last byte is dropped");
    }

    #[test]
    fn picks_the_first_sound_it_can_play() {
        let tapo = [
            ("video", "h264", 90_000, None),
            ("audio", "pcma", 8_000, Some(1)),
        ];
        let (index, info) = pick_audio_stream(tapo.into_iter()).unwrap();
        assert_eq!(index, 1);
        assert_eq!(info.to_string(), "G.711 A-law · 8 kHz · mono");

        let two = [
            ("audio", "mpeg4-generic", 16_000, Some(1)),
            ("audio", "l16", 44_100, Some(2)),
        ];
        let (index, info) = pick_audio_stream(two.into_iter()).unwrap();
        assert_eq!(index, 1);
        assert_eq!(info.to_string(), "PCM 16-bit · 44.1 kHz · stereo");
    }

    #[test]
    fn says_why_there_is_no_sound() {
        let silent = [("video", "h264", 90_000, None)];
        assert_eq!(
            pick_audio_stream(silent.into_iter()).unwrap_err(),
            NoSound::NoAudio
        );
        let aac = [("audio", "mpeg4-generic", 16_000, Some(1))];
        let error = pick_audio_stream(aac.into_iter()).unwrap_err();
        assert_eq!(error, NoSound::Unsupported("AAC".into()));
        assert!(error.to_string().contains("AAC") && error.hint().contains("G.711"));
        let opus = [("audio", "opus", 48_000, Some(2))];
        assert_eq!(
            pick_audio_stream(opus.into_iter()).unwrap_err(),
            NoSound::Unsupported("OPUS".into())
        );
    }

    #[tokio::test]
    async fn a_tap_hands_sound_to_its_listeners() {
        let tap = AudioTap::new();
        let info = AudioInfo {
            codec: AudioCodec::Pcmu,
            sample_rate: 8000,
            channels: 1,
        };
        assert!(!tap.has_listeners());
        let mut state = tap.state();
        assert_eq!(*state.borrow_and_update(), TapState::Waiting);
        tap.set(TapState::Waiting);
        assert!(!state.has_changed().unwrap(), "the same state is no change");
        tap.set(TapState::Playing(info));
        assert_eq!(*state.borrow_and_update(), TapState::Playing(info));

        let mut listener = tap.listen();
        assert!(tap.has_listeners());
        tap.send(info, &[0xff, 0x80]);
        let packet = listener.recv().await.unwrap();
        assert_eq!(packet.samples.len(), 2);
        assert_eq!(packet.samples[0], 0.0);
        assert!(tap.same(&tap.clone()) && !tap.same(&AudioTap::new()));
    }

    #[test]
    fn a_refusal_is_remembered_per_camera() {
        assert_eq!(refusal("cam-a:554"), None);
        remember_refusal("cam-a:554".into(), "EOF".into());
        assert_eq!(refusal("cam-a:554").as_deref(), Some("EOF"));
        assert_eq!(refusal("cam-b:554"), None);
    }
}
