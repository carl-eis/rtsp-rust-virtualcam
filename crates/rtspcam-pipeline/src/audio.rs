//! A camera's sound: a second, audio-only RTSP session that yields decoded samples.
//!
//! The sound has a session of its own instead of riding along with the video, so the video
//! path (and with it the virtual cameras) is untouched, and the camera is only asked for
//! sound while somebody listens. The price is one more connection to the camera while the
//! sound plays.
//!
//! G.711 (A-law and µ-law, what almost every camera sends by default) and uncompressed 16-bit
//! sound are decoded here. AAC and the other compressed formats are not: they need a decoder
//! library, and the error says which format the camera uses.

use std::fmt;
use std::pin::Pin;

use futures::StreamExt as _;
use retina::client::{Demuxed, PlayOptions, SessionOptions, SetupOptions};
use retina::codec::CodecItem;

use crate::error::{ErrorKind, PipelineError};
use crate::source::SourceOptions;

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
pub enum AudioSourceError {
    #[error("this camera sends no sound")]
    NoAudio,
    /// The camera's sound is in a format that isn't decoded (the name, in capitals).
    #[error("the camera's sound format ({0}) can't be played yet")]
    Unsupported(String),
    #[error(transparent)]
    Rtsp(#[from] PipelineError),
}

impl AudioSourceError {
    /// What to try next, if there is something.
    pub fn hint(&self) -> Option<&'static str> {
        match self {
            Self::NoAudio => Some("Check that the microphone is on in the camera's own app."),
            Self::Unsupported(_) => Some("Set the camera's audio to G.711 if it lets you."),
            Self::Rtsp(_) => None,
        }
    }
}

impl From<retina::Error> for AudioSourceError {
    fn from(e: retina::Error) -> Self {
        Self::Rtsp(e.into())
    }
}

/// A playing audio-only RTSP session.
pub struct AudioSource {
    demuxed: Pin<Box<Demuxed>>,
    stream_index: usize,
    info: AudioInfo,
}

impl fmt::Debug for AudioSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AudioSource")
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}

impl AudioSource {
    /// Connects and starts playing the first audio stream that can be decoded.
    pub async fn connect(opts: &SourceOptions) -> Result<Self, AudioSourceError> {
        tokio::time::timeout(opts.connect_timeout, Self::connect_inner(opts))
            .await
            .map_err(|_| {
                PipelineError::new(
                    ErrorKind::Timeout,
                    format!(
                        "no answer from the camera within {} s",
                        opts.connect_timeout.as_secs()
                    ),
                )
            })?
    }

    async fn connect_inner(opts: &SourceOptions) -> Result<Self, AudioSourceError> {
        let session_opts = SessionOptions::default()
            .creds(
                opts.credentials
                    .as_ref()
                    .map(|c| retina::client::Credentials {
                        username: c.username.clone(),
                        password: c.password.to_string(),
                    }),
            )
            .user_agent(format!("RTSP Cam/{}", env!("CARGO_PKG_VERSION")));
        let mut session = retina::client::Session::describe(opts.url.clone(), session_opts).await?;
        let (stream_index, info) = pick_audio_stream(session.streams().iter().map(|s| {
            (
                s.media(),
                s.encoding_name(),
                s.clock_rate_hz(),
                s.channels().map(u16::from),
            )
        }))?;
        let transport = match opts.transport {
            rtspcam_core::Transport::Tcp => retina::client::Transport::Tcp(Default::default()),
            rtspcam_core::Transport::Udp => retina::client::Transport::Udp(Default::default()),
        };
        session
            .setup(stream_index, SetupOptions::default().transport(transport))
            .await?;
        let demuxed = session.play(PlayOptions::default()).await?.demuxed()?;
        Ok(Self {
            demuxed: Box::pin(demuxed),
            stream_index,
            info,
        })
    }

    pub fn info(&self) -> AudioInfo {
        self.info
    }

    /// Waits for the next packet of sound and adds its samples (from -1 to 1, interleaved if
    /// stereo) to `out`. `Ok(false)` means the camera ended the session.
    pub async fn next_samples(&mut self, out: &mut Vec<f32>) -> Result<bool, AudioSourceError> {
        loop {
            let item = match self.demuxed.next().await {
                None => return Ok(false),
                Some(item) => item?,
            };
            let CodecItem::AudioFrame(frame) = item else {
                continue;
            };
            if frame.stream_id() != self.stream_index {
                continue;
            }
            self.info.codec.decode(frame.data(), out);
            return Ok(true);
        }
    }
}

/// The first audio stream that can be decoded, from each stream's media, encoding name,
/// clock rate and channel count.
fn pick_audio_stream<'a>(
    streams: impl Iterator<Item = (&'a str, &'a str, u32, Option<u16>)>,
) -> Result<(usize, AudioInfo), AudioSourceError> {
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
        Some("mpeg4-generic") => AudioSourceError::Unsupported("AAC".to_owned()),
        Some(name) => AudioSourceError::Unsupported(name.to_uppercase()),
        None => AudioSourceError::NoAudio,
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
            AudioSourceError::NoAudio
        );
        let aac = [("audio", "mpeg4-generic", 16_000, Some(1))];
        let error = pick_audio_stream(aac.into_iter()).unwrap_err();
        assert_eq!(error, AudioSourceError::Unsupported("AAC".into()));
        assert!(error.to_string().contains("AAC") && error.hint().is_some());
        let opus = [("audio", "opus", 48_000, Some(2))];
        assert_eq!(
            pick_audio_stream(opus.into_iter()).unwrap_err(),
            AudioSourceError::Unsupported("OPUS".into())
        );
    }
}
