//! Moving the camera on show over ONVIF. Each camera gets a [`Mover`]: a task that looks for
//! the camera's pan and tilt once, then carries out the commands the controls send. The UI
//! thread only sends commands and reads the [`Status`].

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rtspcam_core::CameraControls;
use rtspcam_core::config::StreamConfig;
use rtspcam_onvif::{Credentials, OnvifError, Preset, PtzCamera};
use tokio::sync::mpsc;

/// A movement nobody stopped (the key-up never arrived) is stopped after this long.
const LONGEST_MOVE: Duration = Duration::from_secs(20);
/// A camera that wasn't found is looked for again when it comes back on show, this long after
/// the last try at the earliest.
const LOOK_AGAIN_AFTER: Duration = Duration::from_secs(60);
/// How long a note such as "Going to Front door" stays on the picture.
const NOTE_FOR: Duration = Duration::from_secs(3);

/// Where a camera's ONVIF service is looked for, and with which login.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Key {
    pub(crate) host: String,
    /// `None`: try the usual ports.
    pub(crate) port: Option<u16>,
    pub(crate) credentials: Option<Credentials>,
}

impl Key {
    /// From a stream; `None` when its saved password can't be read.
    pub(crate) fn of(stream: &StreamConfig) -> Option<Self> {
        let credentials = if stream.username.trim().is_empty() {
            None
        } else {
            let (username, password) = stream.credentials()?;
            Some(Credentials {
                username: username.to_owned(),
                password: password.to_owned(),
            })
        };
        Some(Self {
            host: stream.host.trim().to_owned(),
            port: stream.controls.onvif_port,
            credentials,
        })
    }

    fn ports(&self) -> Vec<u16> {
        match self.port {
            Some(port) => vec![port],
            None => CameraControls::USUAL_ONVIF_PORTS.to_vec(),
        }
    }
}

/// What is known about a camera's pan and tilt.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum PtzState {
    /// Still asking the camera.
    #[default]
    Looking,
    Ready {
        can_zoom: bool,
        /// The names of the saved positions.
        presets: Vec<String>,
    },
    /// The camera answered, and can't pan or tilt.
    Absent,
    /// ONVIF couldn't be reached, and why.
    Failed(String),
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Status {
    pub(crate) state: PtzState,
    /// The port ONVIF was found on.
    pub(crate) port: Option<u16>,
    note: Option<(String, Instant)>,
}

impl Status {
    /// What the camera is doing ("Going to Front door"), while it is worth showing.
    pub(crate) fn note(&self, now: Instant) -> &str {
        match &self.note {
            Some((text, until)) if now < *until => text,
            _ => "",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Command {
    /// Speeds from -1 to 1: right, up and in are positive.
    Move {
        pan: f32,
        tilt: f32,
        zoom: f32,
    },
    Stop,
    /// Go to the saved position at this place in the list.
    Goto(usize),
    /// Save where the camera points now.
    Save,
    /// Look for the camera again.
    Retry,
}

type Shared = Arc<Mutex<Status>>;

fn update(shared: &Shared, f: impl FnOnce(&mut Status)) {
    f(&mut shared.lock().unwrap_or_else(PoisonError::into_inner));
}

fn note(shared: &Shared, text: impl Into<String>) {
    let until = Instant::now() + NOTE_FOR;
    update(shared, |s| s.note = Some((text.into(), until)));
}

/// One camera's pan and tilt. Dropping it ends its task (after stopping the camera).
pub(crate) struct Mover {
    pub(crate) key: Key,
    commands: mpsc::UnboundedSender<Command>,
    shared: Shared,
    /// When the camera was last looked for.
    looked: Instant,
}

impl Mover {
    pub(crate) fn start(runtime: &tokio::runtime::Handle, key: Key) -> Self {
        let (commands, receiver) = mpsc::unbounded_channel();
        let shared = Shared::default();
        runtime.spawn(run(key.clone(), receiver, shared.clone()));
        Self {
            key,
            commands,
            shared,
            looked: Instant::now(),
        }
    }

    /// Looks for the camera again if it wasn't found, at most once a minute. For when the
    /// camera comes on show again: it may have been off the last time.
    pub(crate) fn look_again(&mut self, now: Instant) {
        let found = matches!(
            self.status().state,
            PtzState::Ready { .. } | PtzState::Looking
        );
        if !found && now.duration_since(self.looked) >= LOOK_AGAIN_AFTER {
            self.looked = now;
            self.send(Command::Retry);
        }
    }

    pub(crate) fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub(crate) fn status(&self) -> Status {
        self.shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// A sentence for the controls about why ONVIF didn't work.
pub(crate) fn failure_text(error: &OnvifError, key: &Key) -> String {
    let what = match (error, key.port) {
        (OnvifError::Unauthorized, _) => {
            "The camera rejected the user name or password for ONVIF".to_owned()
        }
        (OnvifError::Network(_) | OnvifError::Timeout, Some(port)) => {
            format!("Can't reach ONVIF on port {port}")
        }
        (OnvifError::Network(_) | OnvifError::Timeout, None) => {
            "Can't find ONVIF on this camera".to_owned()
        }
        (e, _) => {
            let mut text = e.to_string();
            if let Some(first) = text.get(..1) {
                text = first.to_uppercase() + &text[1..];
            }
            text
        }
    };
    match error.hint() {
        Some(hint) => format!("{what}. {hint}"),
        None => format!("{what}."),
    }
}

/// What to show when the camera's pan and tilt wasn't found. A camera that has none, or (with
/// the port left to the app) doesn't answer ONVIF at all, simply gets no pad: most cameras
/// can't turn, and that isn't a problem to report. A port that was typed in, or a login the
/// camera rejects, is.
fn quiet_or_failed(error: &OnvifError, key: &Key) -> PtzState {
    match error {
        OnvifError::NoPtz => PtzState::Absent,
        OnvifError::Unauthorized => PtzState::Failed(failure_text(error, key)),
        _ if key.port.is_none() => PtzState::Absent,
        e => PtzState::Failed(failure_text(e, key)),
    }
}

/// A name for a new saved position that `existing` doesn't have: "Position 4".
pub(crate) fn new_preset_name(existing: &[Preset]) -> String {
    (existing.len() + 1..)
        .map(|n| format!("Position {n}"))
        .find(|name| !existing.iter().any(|p| p.name.eq_ignore_ascii_case(name)))
        .unwrap_or_else(|| "Position".to_owned())
}

async fn run(key: Key, mut commands: mpsc::UnboundedReceiver<Command>, shared: Shared) {
    loop {
        update(&shared, |s| s.state = PtzState::Looking);
        let found = PtzCamera::find(&key.host, &key.ports(), key.credentials.as_ref()).await;
        let camera = match found {
            Ok(camera) => camera,
            Err(e) => {
                tracing::debug!(host = %key.host, error = %e, "no ONVIF pan and tilt");
                let state = quiet_or_failed(&e, &key);
                update(&shared, |s| s.state = state);
                // Nothing to do until somebody asks to look again.
                loop {
                    match commands.recv().await {
                        Some(Command::Retry) => break,
                        Some(_) => {}
                        None => return,
                    }
                }
                continue;
            }
        };
        tracing::info!(host = %key.host, port = camera.port(), zoom = camera.can_zoom(), "ONVIF pan and tilt found");
        let mut presets = load_presets(&camera).await;
        publish(&shared, &camera, &presets);
        if !drive(&camera, &mut presets, &mut commands, &shared).await {
            return;
        }
    }
}

async fn load_presets(camera: &PtzCamera) -> Vec<Preset> {
    match camera.presets().await {
        Ok(presets) => presets,
        Err(e) => {
            // Some cameras move but keep their saved positions to themselves.
            tracing::debug!(error = %e, "the camera lists no saved positions");
            Vec::new()
        }
    }
}

fn publish(shared: &Shared, camera: &PtzCamera, presets: &[Preset]) {
    let state = PtzState::Ready {
        can_zoom: camera.can_zoom(),
        presets: presets.iter().map(|p| p.name.clone()).collect(),
    };
    let port = camera.port();
    update(shared, |s| {
        s.state = state;
        s.port = Some(port);
    });
}

/// Carries out commands until the controls go away (`false`) or ask to look for the camera
/// again (`true`).
async fn drive(
    camera: &PtzCamera,
    presets: &mut Vec<Preset>,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    shared: &Shared,
) -> bool {
    let mut moving = false;
    loop {
        let command = if moving {
            match tokio::time::timeout(LONGEST_MOVE, commands.recv()).await {
                Ok(command) => command,
                Err(_) => Some(Command::Stop),
            }
        } else {
            commands.recv().await
        };
        let Some(command) = command else {
            if moving {
                let _ = camera.stop().await;
            }
            return false;
        };
        let done = match command {
            Command::Move { pan, tilt, zoom } => {
                moving = true;
                camera.start_move(pan, tilt, zoom).await
            }
            Command::Stop => {
                moving = false;
                camera.stop().await
            }
            Command::Goto(index) => match presets.get(index) {
                Some(preset) => {
                    note(shared, format!("Going to {}", preset.name));
                    camera.goto_preset(&preset.token).await
                }
                None => Ok(()),
            },
            Command::Save => {
                let name = new_preset_name(presets);
                match camera.save_preset(&name).await {
                    Ok(_) => {
                        *presets = load_presets(camera).await;
                        publish(shared, camera, presets);
                        note(shared, format!("Saved as “{name}”"));
                        Ok(())
                    }
                    Err(e) => Err(e),
                }
            }
            Command::Retry => return true,
        };
        if let Err(e) = done {
            tracing::warn!(error = %e, "the camera didn't do as asked");
            note(shared, format!("The camera didn't do that: {e}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use rtspcam_core::Secret;

    use super::*;

    fn preset(name: &str) -> Preset {
        Preset {
            token: name.into(),
            name: name.into(),
        }
    }

    #[test]
    fn new_positions_get_a_free_name() {
        assert_eq!(new_preset_name(&[]), "Position 1");
        let some = [preset("Front door"), preset("position 3"), preset("Sofa")];
        assert_eq!(new_preset_name(&some), "Position 4");
        let taken = [preset("Position 2"), preset("x")];
        assert_eq!(new_preset_name(&taken), "Position 3");
    }

    #[test]
    fn the_key_follows_the_stream() {
        let mut s = StreamConfig::new("cam", " 192.168.8.78 ");
        assert_eq!(Key::of(&s).unwrap().ports(), [2020, 80, 8000, 8899]);
        s.controls.onvif_port = Some(8080);
        s.username = "admin".into();
        s.password = Some(Secret::new("pw"));
        let key = Key::of(&s).unwrap();
        assert_eq!(key.host, "192.168.8.78");
        assert_eq!(key.ports(), [8080]);
        assert_eq!(key.credentials.unwrap().password, "pw");
    }

    #[test]
    fn failures_read_as_sentences() {
        let mut key = Key {
            host: "cam".into(),
            port: Some(2020),
            credentials: None,
        };
        let text = failure_text(&OnvifError::Timeout, &key);
        assert!(
            text.starts_with("Can't reach ONVIF on port 2020. Check"),
            "{text}"
        );
        key.port = None;
        let text = failure_text(&OnvifError::Network("x".into()), &key);
        assert!(
            text.starts_with("Can't find ONVIF on this camera."),
            "{text}"
        );
        let text = failure_text(&OnvifError::Fault("boom".into()), &key);
        assert!(
            text.starts_with("The camera reported an error: boom."),
            "{text}"
        );
    }

    #[test]
    fn only_real_problems_are_reported() {
        let mut key = Key {
            host: "cam".into(),
            port: None,
            credentials: None,
        };
        // Left to the app: a camera without ONVIF just has no pad.
        assert_eq!(
            quiet_or_failed(&OnvifError::Timeout, &key),
            PtzState::Absent
        );
        assert_eq!(quiet_or_failed(&OnvifError::NoPtz, &key), PtzState::Absent);
        assert!(matches!(
            quiet_or_failed(&OnvifError::Unauthorized, &key),
            PtzState::Failed(_)
        ));
        // A port somebody typed that doesn't answer is worth saying.
        key.port = Some(2020);
        assert!(matches!(
            quiet_or_failed(&OnvifError::Timeout, &key),
            PtzState::Failed(_)
        ));
        assert_eq!(quiet_or_failed(&OnvifError::NoPtz, &key), PtzState::Absent);
    }

    #[test]
    fn notes_expire() {
        let shared = Shared::default();
        note(&shared, "Going to Sofa");
        let status = shared.lock().unwrap().clone();
        let now = Instant::now();
        assert_eq!(status.note(now), "Going to Sofa");
        assert_eq!(status.note(now + NOTE_FOR + Duration::from_secs(1)), "");
    }
}
