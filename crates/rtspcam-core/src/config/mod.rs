//! The JSON configuration model.
//!
//! The whole configuration is one JSON object stored in `config.json` in the user's config
//! folder ([`crate::paths::config_file`], read and written by [`ConfigStore`]). Every field has a
//! default, so older or hand-written files load, and unknown fields are kept in `extra` and
//! written back unchanged.

mod migrate;
mod picture;
mod protocol;
mod store;
mod templates;
mod transfer;
mod url;
mod validate;
#[cfg(feature = "watch")]
mod watch;

use std::net::Ipv6Addr;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

pub use migrate::{CURRENT_VERSION, Migration};
pub use picture::{Crop, MAX_CROP_PERCENT, OnDisconnect, Picture, Rotation};
pub use protocol::Protocol;
pub use store::{ConfigStore, CopyThenRename, Document, FileReplace, JsonStore};
pub use templates::{BRAND_TEMPLATES, BrandTemplate, find_template};
pub use transfer::{ExportError, ImportReport, export_streams, import_streams, unique_stream_name};
pub use url::{StreamUrl, UrlError, parse_stream_url};
pub use validate::{Field, Problem, ValidationIssue};
#[cfg(feature = "watch")]
pub use watch::ConfigWatcher;

use crate::secret::Secret;

/// Root of `config.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Schema version, used for migrations. See [`CURRENT_VERSION`].
    pub version: u64,
    pub settings: AppSettings,
    pub streams: Vec<StreamConfig>,
    /// Fields this build doesn't know about, kept so saving doesn't drop them.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            settings: AppSettings::default(),
            streams: Vec::new(),
            extra: Map::new(),
        }
    }
}

impl Config {
    pub fn stream(&self, id: Uuid) -> Option<&StreamConfig> {
        self.streams.iter().find(|s| s.id == id)
    }

    pub fn stream_mut(&mut self, id: Uuid) -> Option<&mut StreamConfig> {
        self.streams.iter_mut().find(|s| s.id == id)
    }
}

/// App-wide settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    /// Launch at sign-in (Windows: the HKCU `Run` key), so cameras exist before other apps
    /// start. The name predates the other OSes and is kept for the file format.
    pub start_with_windows: bool,
    /// Minimizing hides the window and leaves only the tray icon.
    pub minimize_to_tray: bool,
    pub log_level: LogLevel,
    /// Light or dark window, or whatever the OS uses.
    pub theme: Theme,
    /// Decode on the graphics card when this computer has one that can. Kept as set when
    /// there is none, so a config moved to a computer with one uses it there.
    pub hardware_decoding: bool,
    /// How the window's Motion view switches between cameras.
    #[serde(skip_serializing_if = "MotionSettings::is_default")]
    pub motion: MotionSettings,
    /// Playing the cameras' sound in the window.
    #[serde(skip_serializing_if = "SoundSettings::is_default")]
    pub sound: SoundSettings,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            start_with_windows: false,
            minimize_to_tray: false,
            log_level: LogLevel::Info,
            theme: Theme::System,
            hardware_decoding: true,
            motion: MotionSettings::default(),
            sound: SoundSettings::default(),
            extra: Map::new(),
        }
    }
}

/// How the window's Motion view switches between the cameras it watches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MotionSettings {
    /// After the camera on show stops moving, wait this long before another camera's motion
    /// takes over.
    pub hold_seconds: u32,
    /// Stay at least this long on a camera after switching to it.
    pub min_seconds: u32,
}

impl MotionSettings {
    /// Longest hold or minimum time the settings offer.
    pub const MAX_SECONDS: u32 = 600;

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for MotionSettings {
    fn default() -> Self {
        Self {
            hold_seconds: 10,
            min_seconds: 3,
        }
    }
}

/// How the window plays the sound of the camera on show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundSettings {
    /// The output device: empty for the system's default, or an `output:` id from
    /// `rtspcam-audio`.
    pub output: String,
    /// Sound is off when the app opens, until it is turned on.
    pub start_muted: bool,
    /// In the Motion view the sound goes with the picture when the view switches camera.
    /// Off: it stays on the camera it was turned on for.
    pub follow_motion: bool,
}

impl SoundSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for SoundSettings {
    fn default() -> Self {
        Self {
            output: String::new(),
            start_muted: true,
            follow_motion: true,
        }
    }
}

/// The controls on a camera's picture in the window: its sound, and moving it over ONVIF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraControls {
    /// Offer the camera's sound (the volume control on the picture).
    pub sound: bool,
    /// Volume, 0 to 100, as last set on the picture.
    pub volume: u8,
    /// Look for pan and tilt over ONVIF and show the controls if the camera has them.
    pub ptz: bool,
    /// The camera's ONVIF port. `None`: try the usual ones ([`Self::USUAL_ONVIF_PORTS`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub onvif_port: Option<u16>,
    /// How fast the arrows move the camera, 1 to 10.
    pub speed: u8,
    /// For cameras mounted upside down: the arrows go the other way.
    pub swap_pan: bool,
    pub swap_tilt: bool,
}

impl CameraControls {
    pub const MAX_SPEED: u8 = 10;
    pub const MAX_VOLUME: u8 = 100;
    /// Where cameras usually serve ONVIF: 2020 (TP-Link Tapo), 80, 8000 (Hikvision, Reolink),
    /// 8899 (many small cameras).
    pub const USUAL_ONVIF_PORTS: [u16; 4] = [2020, 80, 8000, 8899];

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for CameraControls {
    fn default() -> Self {
        Self {
            sound: true,
            volume: 70,
            ptz: true,
            onvif_port: None,
            speed: 5,
            swap_pan: false,
            swap_tilt: false,
        }
    }
}

/// Whether the window's Motion view watches a camera, and how little change counts as motion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MotionWatch {
    pub watch: bool,
    /// 1 (only large changes count) to 100 (small changes count).
    pub sensitivity: u8,
}

impl MotionWatch {
    pub const MAX_SENSITIVITY: u8 = 100;

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for MotionWatch {
    fn default() -> Self {
        Self {
            watch: false,
            sensitivity: 50,
        }
    }
}

/// One RTSP source, exposed as one virtual webcam.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StreamConfig {
    /// Stable identity: names the IPC pipe and the virtual camera. Generated if missing.
    pub id: Uuid,
    /// Shown as the webcam name (on Windows "<name> – Windows Virtual Camera"). Must be unique.
    pub name: String,
    pub enabled: bool,
    pub protocol: Protocol,
    /// IPv4, IPv6 or hostname.
    pub host: String,
    pub port: u16,
    /// For example `/Streaming/Channels/101`. May be empty.
    pub path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub username: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<Secret>,
    pub transport: Transport,
    pub output: OutputFormat,
    pub fit_mode: FitMode,
    /// Rotate, flip, crop, text overlay, and what to show when the stream drops.
    #[serde(skip_serializing_if = "Picture::is_default")]
    pub picture: Picture,
    /// Only connect while an app is using the webcam or the preview is open.
    pub on_demand: bool,
    /// Watched by the window's Motion view. Only the window uses it: changing it doesn't
    /// touch the stream or its virtual camera (see [`StreamConfig::same_camera`]).
    #[serde(skip_serializing_if = "MotionWatch::is_default")]
    pub motion: MotionWatch,
    /// Sound and pan/tilt on the picture. Window-only, like [`motion`](Self::motion).
    #[serde(skip_serializing_if = "CameraControls::is_default")]
    pub controls: CameraControls,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for StreamConfig {
    fn default() -> Self {
        let protocol = Protocol::default();
        Self {
            id: Uuid::new_v4(),
            name: String::new(),
            enabled: true,
            port: protocol.default_port().unwrap_or_default(),
            protocol,
            host: String::new(),
            path: String::new(),
            username: String::new(),
            password: None,
            transport: Transport::default(),
            output: OutputFormat::default(),
            fit_mode: FitMode::default(),
            picture: Picture::default(),
            on_demand: true,
            motion: MotionWatch::default(),
            controls: CameraControls::default(),
            extra: Map::new(),
        }
    }
}

impl StreamConfig {
    /// Whether `other` makes the same camera: equal in everything but the window-only
    /// settings ([`motion`](Self::motion) and [`controls`](Self::controls)), so the stream
    /// needn't restart.
    pub fn same_camera(&self, other: &Self) -> bool {
        Self {
            motion: other.motion,
            controls: other.controls,
            ..self.clone()
        } == *other
    }

    /// A new enabled stream with default settings and a fresh id.
    pub fn new(name: impl Into<String>, host: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            host: host.into(),
            ..Self::default()
        }
    }

    /// The stream URL, `rtsp://host:port/path`.
    ///
    /// Credentials are never included; pass them to the RTSP client separately so they can't
    /// leak into logs. IPv6 addresses are bracketed and a zone id's `%` is percent-encoded.
    pub fn url(&self) -> String {
        format!(
            "{}://{}:{}{}",
            self.protocol.scheme(),
            url_host(&self.host),
            self.port,
            normalize_path(&self.path)
        )
    }

    /// Username and password, if a username is set and the password could be decrypted.
    pub fn credentials(&self) -> Option<(&str, &str)> {
        let user = self.username.trim();
        if user.is_empty() {
            return None;
        }
        let pass = match &self.password {
            Some(secret) => secret.expose()?,
            None => "",
        };
        Some((user, pass))
    }
}

/// Formats a host for a URL: IPv6 literals are bracketed (`[fe80::1%25eth0]`).
fn url_host(host: &str) -> String {
    let host = host.trim();
    let bare = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    let (addr, zone) = match bare.split_once('%') {
        Some((addr, zone)) => (addr, Some(zone.strip_prefix("25").unwrap_or(zone))),
        None => (bare, None),
    };
    if addr.parse::<Ipv6Addr>().is_err() {
        return host.to_owned();
    }
    match zone {
        Some(zone) => format!("[{addr}%25{zone}]"),
        None => format!("[{addr}]"),
    }
}

/// Makes sure a non-empty path starts with `/`.
fn normalize_path(path: &str) -> String {
    let path = path.trim();
    if path.is_empty() || path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    }
}

/// RTP transport.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    /// RTP interleaved in the RTSP TCP connection. Works through NAT and firewalls.
    #[default]
    Tcp,
    Udp,
}

/// How the source picture is fitted to the advertised output size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FitMode {
    /// Scale to fit and pad with black bars.
    #[default]
    Letterbox,
    /// Scale to fill and cut off the overflow.
    Crop,
    /// Scale to fill, ignoring the aspect ratio.
    Stretch,
}

/// Size and frame rate the virtual camera advertises.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputFormat {
    /// With [`source`](Self::source) set, the size used until the camera's own size is known
    /// (and the size older versions, which don't know `source`, use).
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Offer the camera's own picture size (no scaling) instead of `width` x `height`. The size
    /// is known only once the stream has connected; see [`source_size`](Self::source_size).
    #[serde(skip_serializing_if = "is_false")]
    pub source: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl OutputFormat {
    /// Resolutions the virtual camera offers, largest first.
    pub const RESOLUTIONS: [(u32, u32); 3] = [(1920, 1080), (1280, 720), (640, 480)];
    /// Frame rates the virtual camera offers.
    pub const FRAME_RATES: [u32; 3] = [60, 30, 15];
    /// The largest picture a camera can offer (the IPC limit, `rtspcam_ipc::MAX_WIDTH` and
    /// `MAX_HEIGHT`).
    pub const MAX_SIZE: (u32, u32) = (4096, 2160);
    /// The size a "Source" output offers before the camera's own size is known.
    pub const SOURCE_FALLBACK: (u32, u32) = (1920, 1080);

    /// The "Source" output at `fps`.
    pub fn source(fps: u32) -> Self {
        let (width, height) = Self::SOURCE_FALLBACK;
        Self {
            width,
            height,
            fps,
            source: true,
        }
    }

    pub fn is_supported(&self) -> bool {
        (self.source || Self::RESOLUTIONS.contains(&(self.width, self.height)))
            && Self::FRAME_RATES.contains(&self.fps)
    }

    /// The size to offer for a camera whose pictures are `width` x `height`: the same, made
    /// even (NV12, YUY2 and I420 need it) and shrunk to fit [`MAX_SIZE`](Self::MAX_SIZE) with
    /// the same shape. `None` for a picture too small to offer.
    pub fn source_size(width: u32, height: u32) -> Option<(u32, u32)> {
        let (mw, mh) = Self::MAX_SIZE;
        let (w, h) = (u64::from(width), u64::from(height));
        let (w, h) = if w > u64::from(mw) || h > u64::from(mh) {
            // The side that overflows most decides the scale.
            if w * u64::from(mh) >= h * u64::from(mw) {
                (u64::from(mw), h * u64::from(mw) / w)
            } else {
                (w * u64::from(mh) / h, u64::from(mh))
            }
        } else {
            (w, h)
        };
        let (w, h) = ((w & !1) as u32, (h & !1) as u32);
        (w >= 2 && h >= 2).then_some((w, h))
    }
}

impl Default for OutputFormat {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            fps: 30,
            source: false,
        }
    }
}

/// The window's colours.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    /// Follow the OS's light or dark setting.
    #[default]
    System,
    Light,
    Dark,
}

/// Log verbosity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
    Trace,
}

impl LogLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }
}

impl From<LogLevel> for tracing::level_filters::LevelFilter {
    fn from(level: LogLevel) -> Self {
        match level {
            LogLevel::Error => Self::ERROR,
            LogLevel::Warn => Self::WARN,
            LogLevel::Info => Self::INFO,
            LogLevel::Debug => Self::DEBUG,
            LogLevel::Trace => Self::TRACE,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn stream(host: &str, port: u16, path: &str) -> StreamConfig {
        StreamConfig {
            port,
            path: path.into(),
            ..StreamConfig::new("cam", host)
        }
    }

    #[test]
    fn url_ipv4_and_hostname() {
        assert_eq!(
            stream("192.168.1.50", 554, "/Streaming/Channels/101").url(),
            "rtsp://192.168.1.50:554/Streaming/Channels/101"
        );
        assert_eq!(
            stream("cam.local", 8554, "live").url(),
            "rtsp://cam.local:8554/live"
        );
        assert_eq!(stream(" cam.local ", 554, "").url(), "rtsp://cam.local:554");
    }

    #[test]
    fn url_ipv6_is_bracketed() {
        assert_eq!(stream("::1", 554, "/a").url(), "rtsp://[::1]:554/a");
        assert_eq!(stream("[fe80::1]", 554, "").url(), "rtsp://[fe80::1]:554");
        assert_eq!(
            stream("fe80::1%eth0", 554, "").url(),
            "rtsp://[fe80::1%25eth0]:554"
        );
        assert_eq!(
            stream("[fe80::1%25eth0]", 554, "").url(),
            "rtsp://[fe80::1%25eth0]:554"
        );
    }

    #[test]
    fn url_never_contains_credentials() {
        let mut s = stream("10.0.0.2", 554, "/x");
        s.username = "admin".into();
        s.password = Some(Secret::new("hunter2"));
        let url = s.url();
        assert!(!url.contains("admin") && !url.contains("hunter2") && !url.contains('@'));
        assert_eq!(s.credentials(), Some(("admin", "hunter2")));
    }

    #[test]
    fn motion_settings_are_window_only_and_left_out_when_default() {
        let a = stream("10.0.0.2", 554, "/x");
        let mut b = a.clone();
        b.motion = MotionWatch {
            watch: true,
            sensitivity: 80,
        };
        assert!(a.same_camera(&b) && b.same_camera(&a));
        b.path = "/y".into();
        assert!(!a.same_camera(&b));

        // Nothing new in the file until the settings are used.
        let json = serde_json::to_value(&a).unwrap();
        assert!(json.get("motion").is_none());
        let json = serde_json::to_value(AppSettings::default()).unwrap();
        assert!(json.get("motion").is_none());

        let read: StreamConfig =
            serde_json::from_value(json!({ "host": "cam", "motion": { "watch": true } })).unwrap();
        assert_eq!(
            read.motion,
            MotionWatch {
                watch: true,
                sensitivity: 50
            }
        );
        let read: AppSettings =
            serde_json::from_value(json!({ "motion": { "hold_seconds": 30 } })).unwrap();
        assert_eq!(
            read.motion,
            MotionSettings {
                hold_seconds: 30,
                min_seconds: 3
            }
        );
    }

    #[test]
    fn controls_are_window_only_and_left_out_when_default() {
        let a = StreamConfig::new("cam", "192.168.1.50");
        let mut b = a.clone();
        b.controls.onvif_port = Some(2020);
        b.controls.volume = 30;
        assert!(a.same_camera(&b) && b.same_camera(&a));

        let json = serde_json::to_value(&a).unwrap();
        assert!(json.get("controls").is_none());
        let json = serde_json::to_value(AppSettings::default()).unwrap();
        assert!(json.get("sound").is_none());

        let json = serde_json::to_value(&b).unwrap();
        assert_eq!(json["controls"]["onvif_port"], 2020);
        let read: StreamConfig =
            serde_json::from_value(json!({ "host": "cam", "controls": { "swap_pan": true } }))
                .unwrap();
        assert_eq!(
            read.controls,
            CameraControls {
                swap_pan: true,
                ..CameraControls::default()
            }
        );
        let read: AppSettings =
            serde_json::from_value(json!({ "sound": { "start_muted": false } })).unwrap();
        assert!(!read.sound.start_muted && read.sound.follow_motion);
    }

    #[test]
    fn missing_fields_use_defaults() {
        let config: Config = serde_json::from_value(json!({
            "streams": [{ "name": "Front Door", "host": "192.168.1.50" }]
        }))
        .unwrap();

        assert_eq!(config.version, CURRENT_VERSION);
        assert_eq!(config.settings, AppSettings::default());
        assert!(!config.settings.minimize_to_tray);
        assert!(!config.settings.start_with_windows);
        assert!(config.settings.hardware_decoding, "on unless turned off");

        let s = &config.streams[0];
        assert_eq!(s.protocol, Protocol::Rtsp);
        assert_eq!(s.port, 554);
        assert_eq!(s.transport, Transport::Tcp);
        assert_eq!(
            s.output,
            OutputFormat {
                width: 1280,
                height: 720,
                fps: 30,
                source: false
            }
        );
        assert_eq!(s.fit_mode, FitMode::Letterbox);
        assert!(s.enabled);
        assert!(s.password.is_none());
        assert!(!s.id.is_nil());
    }

    #[test]
    fn empty_object_is_default_config() {
        let config: Config = serde_json::from_str("{}").unwrap();
        assert_eq!(config, Config::default());
    }

    #[test]
    fn unknown_fields_are_preserved() {
        let input = json!({
            "version": 1,
            "future_setting": { "a": 1 },
            "settings": { "minimize_to_tray": true, "language": "de" },
            "streams": [{ "name": "A", "host": "h", "ptz": true }]
        });
        let config: Config = serde_json::from_value(input).unwrap();
        let out = serde_json::to_value(&config).unwrap();
        assert_eq!(out["future_setting"], json!({ "a": 1 }));
        assert_eq!(out["settings"]["language"], "de");
        assert_eq!(out["streams"][0]["ptz"], true);
    }

    #[test]
    fn unsupported_protocol_still_loads() {
        let config: Config = serde_json::from_value(json!({
            "streams": [
                { "name": "A", "host": "h", "protocol": "http" },
                { "name": "B", "host": "h" }
            ]
        }))
        .unwrap();
        assert_eq!(
            config.streams[0].protocol,
            Protocol::Unsupported("http".into())
        );
        assert_eq!(config.streams[1].protocol, Protocol::Rtsp);
        let out = serde_json::to_value(&config).unwrap();
        assert_eq!(out["streams"][0]["protocol"], "http");
    }

    #[test]
    fn json_round_trip() {
        crate::secret::test_store::install();
        let mut config = Config::default();
        config.settings.minimize_to_tray = true;
        config.settings.log_level = LogLevel::Debug;
        config.settings.theme = Theme::Dark;
        let mut s = StreamConfig::new("Front Door", "192.168.1.50");
        s.path = "/Streaming/Channels/101".into();
        s.username = "admin".into();
        s.password = Some(Secret::new("hunter2"));
        s.transport = Transport::Udp;
        s.output = OutputFormat {
            width: 1920,
            height: 1080,
            fps: 15,
            source: false,
        };
        s.fit_mode = FitMode::Crop;
        s.on_demand = false;
        config.streams.push(s);

        let text = serde_json::to_string_pretty(&config).unwrap();
        assert!(!text.contains("hunter2"));
        assert!(text.contains("\"password\": \"keyfile:"));
        let back: Config = serde_json::from_str(&text).unwrap();
        assert_eq!(back, config);
    }

    #[test]
    fn source_output_round_trips_and_is_left_out_when_off() {
        let mut s = StreamConfig::new("Door", "10.0.0.2");
        let out = serde_json::to_value(&s).unwrap();
        assert_eq!(
            out["output"],
            json!({ "width": 1280, "height": 720, "fps": 30 }),
            "configs without \"Source\" are written as before"
        );
        s.output = OutputFormat::source(60);
        let out = serde_json::to_value(&s).unwrap();
        assert_eq!(
            out["output"],
            json!({ "width": 1920, "height": 1080, "fps": 60, "source": true })
        );
        let back: StreamConfig = serde_json::from_value(out).unwrap();
        assert_eq!(back.output, s.output);
        assert!(back.output.is_supported());
    }

    #[test]
    fn supported_outputs() {
        let fixed = |width, height, fps| OutputFormat {
            width,
            height,
            fps,
            source: false,
        };
        assert!(fixed(1920, 1080, 60).is_supported());
        assert!(fixed(640, 480, 15).is_supported());
        assert!(!fixed(1280, 720, 25).is_supported());
        assert!(!fixed(2560, 1440, 30).is_supported());
        // "Source" takes any size (the camera's replaces it), but not any rate.
        assert!(OutputFormat::source(30).is_supported());
        let odd = OutputFormat {
            width: 7,
            ..OutputFormat::source(30)
        };
        assert!(odd.is_supported());
        assert!(!OutputFormat::source(24).is_supported());
    }

    #[test]
    fn source_sizes_are_even_and_within_the_limits() {
        assert_eq!(OutputFormat::source_size(1920, 1080), Some((1920, 1080)));
        assert_eq!(OutputFormat::source_size(2560, 1440), Some((2560, 1440)));
        assert_eq!(OutputFormat::source_size(3840, 2160), Some((3840, 2160)));
        assert_eq!(OutputFormat::source_size(1281, 721), Some((1280, 720)));
        // Too large: shrunk to fit, keeping the shape.
        assert_eq!(OutputFormat::source_size(4000, 3000), Some((2880, 2160)));
        assert_eq!(OutputFormat::source_size(8192, 2160), Some((4096, 1080)));
        assert_eq!(OutputFormat::source_size(7680, 4320), Some((3840, 2160)));
        assert_eq!(OutputFormat::source_size(1, 1), None);
        assert_eq!(OutputFormat::source_size(0, 720), None);
    }

    #[test]
    fn plan_example_parses() {
        let config: Config = serde_json::from_value(json!({
          "version": 1,
          "settings": { "start_with_windows": false, "minimize_to_tray": true, "log_level": "info" },
          "streams": [{
              "id": "6f1c2d3e-8a4b-4c5d-9e0f-112233445566",
              "name": "Front Door",
              "enabled": true,
              "protocol": "rtsp",
              "host": "192.168.1.50",
              "port": 554,
              "path": "/Streaming/Channels/101",
              "username": "admin",
              "password": "dpapi:AQAAANCMnd8BFdERjHoAwE/Cl+sBAAAA",
              "transport": "tcp",
              "output": { "width": 1280, "height": 720, "fps": 30 },
              "fit_mode": "letterbox",
              "on_demand": true
          }]
        }))
        .unwrap();
        let s = &config.streams[0];
        assert_eq!(s.url(), "rtsp://192.168.1.50:554/Streaming/Channels/101");
        // Encrypted by someone else: kept, but not usable.
        assert!(s.password.as_ref().unwrap().expose().is_none());
        assert!(s.extra.is_empty());
    }
}
