//! The controls on the picture of the camera on show (`ui/controls.slint`): its sound
//! ([`super::sound`]) and moving it over ONVIF ([`super::ptz`]). This module decides what runs
//! for which camera and keeps the `CamControls` global up to date; it runs on the UI thread,
//! from the window's timer.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use rtspcam_core::CameraControls;
use rtspcam_core::config::StreamConfig;
use slint::{ComponentHandle as _, Model as _, ModelRc, SharedString, VecModel};
use uuid::Uuid;

use super::app::App;
use super::generated::CamControls;
use super::ptz::{Command, Key, Mover, PtzState};
use super::sound::{Listener, SoundState};

/// The `CamControls.sound-state` values.
const SOUND_OFF: i32 = 0;
const SOUND_CONNECTING: i32 = 1;
const SOUND_PLAYING: i32 = 2;
const SOUND_FAILED: i32 = 3;

/// The `CamControls.ptz-state` values.
const PTZ_NONE: i32 = 0;
const PTZ_LOOKING: i32 = 1;
const PTZ_READY: i32 = 2;
const PTZ_FAILED: i32 = 3;

pub(crate) struct Controls {
    /// Sound is off. One switch for every camera; it starts as the settings say.
    muted: Cell<bool>,
    /// With "sound follows the picture" off in the Motion view: the camera whose sound plays.
    pinned: Cell<Option<Uuid>>,
    listener: RefCell<Option<Listener>>,
    /// The pan and tilt of each camera that has been on show, so coming back to a camera
    /// doesn't ask it everything again.
    movers: RefCell<HashMap<Uuid, Mover>>,
    /// The camera the controls were last shown for.
    shown: Cell<Option<Uuid>>,
    /// The camera whose volume the slider shows.
    volume_of: Cell<Option<Uuid>>,
}

impl Controls {
    pub(crate) fn new(start_muted: bool) -> Self {
        Self {
            muted: Cell::new(start_muted),
            pinned: Cell::new(None),
            listener: RefCell::default(),
            movers: RefCell::default(),
            shown: Cell::new(None),
            volume_of: Cell::new(None),
        }
    }

    /// Stops the sound and lets go of every camera. For when the app quits.
    pub(crate) fn shutdown(&self) {
        self.listener.borrow_mut().take();
        self.movers.borrow_mut().clear();
    }
}

/// The speeds for a press of the arrows (`dx`, `dy`) or the zoom buttons (`dz`), each -1, 0
/// or 1, with the camera's speed setting and swaps applied.
pub(crate) fn velocity(controls: &CameraControls, dx: i32, dy: i32, dz: i32) -> (f32, f32, f32) {
    let speed = f32::from(controls.speed.clamp(1, CameraControls::MAX_SPEED))
        / f32::from(CameraControls::MAX_SPEED);
    let axis = |d: i32, swap: bool| {
        let d = d.signum() as f32;
        if swap { -d * speed } else { d * speed }
    };
    (
        axis(dx, controls.swap_pan),
        axis(dy, controls.swap_tilt),
        axis(dz, false),
    )
}

/// The camera whose sound plays: the one on show, or the pinned one when the Motion view's
/// sound doesn't follow the picture.
fn sound_camera(
    shown: Option<Uuid>,
    pinned: Option<Uuid>,
    motion: bool,
    follow: bool,
) -> Option<Uuid> {
    if motion && !follow && shown.is_some() {
        pinned.or(shown)
    } else {
        shown
    }
}

/// Wires the controls' callbacks. Called once.
pub(crate) fn connect(app: &Rc<App>) {
    let Some(ui) = app.ui() else { return };
    let g = ui.global::<CamControls>();
    g.set_muted(app.controls.muted.get());

    let me = Rc::downgrade(app);
    g.on_toggle_mute(move || {
        let Some(app) = me.upgrade() else { return };
        let c = &app.controls;
        c.muted.set(!c.muted.get());
        // The sound belongs to the camera it was turned on for.
        c.pinned.set(app.shown_camera());
        sync(&app);
    });

    let me = Rc::downgrade(app);
    g.on_volume_changed(move || {
        let Some(app) = me.upgrade() else { return };
        let Some(ui) = app.ui() else { return };
        let volume = volume_of(&ui.global::<CamControls>());
        let c = &app.controls;
        if let Some(listener) = c.listener.borrow().as_ref() {
            listener.set_volume(volume);
        }
        // Moving the slider turns the sound on, as on any player.
        if c.muted.get() && volume > 0 {
            c.muted.set(false);
            c.pinned.set(app.shown_camera());
            sync(&app);
        }
    });

    let me = Rc::downgrade(app);
    g.on_volume_set(move || {
        let Some(app) = me.upgrade() else { return };
        let Some(ui) = app.ui() else { return };
        let volume = volume_of(&ui.global::<CamControls>());
        let Some(id) = sound_target(&app) else { return };
        change_controls(&app, id, |controls| controls.volume = volume);
    });

    let me = Rc::downgrade(app);
    g.on_move(move |dx, dy, dz| {
        let Some(app) = me.upgrade() else { return };
        let Some(stream) = shown_stream(&app) else {
            return;
        };
        let (pan, tilt, zoom) = velocity(&stream.controls, dx, dy, dz);
        send(&app, stream.id, Command::Move { pan, tilt, zoom });
    });

    macro_rules! command {
        ($callback:ident, $command:expr) => {{
            let me = Rc::downgrade(app);
            g.$callback(move || {
                let Some(app) = me.upgrade() else { return };
                if let Some(id) = app.shown_camera() {
                    send(&app, id, $command);
                }
            });
        }};
    }
    command!(on_stop, Command::Stop);
    command!(on_save_preset, Command::Save);
    command!(on_retry, Command::Retry);

    let me = Rc::downgrade(app);
    g.on_goto_preset(move |index| {
        let Some(app) = me.upgrade() else { return };
        if let (Some(id), Ok(index)) = (app.shown_camera(), usize::try_from(index)) {
            send(&app, id, Command::Goto(index));
        }
    });
}

fn volume_of(g: &CamControls<'_>) -> u8 {
    g.get_volume().round().clamp(0.0, 100.0) as u8
}

fn shown_stream(app: &App) -> Option<StreamConfig> {
    let id = app.shown_camera()?;
    app.core.config.borrow().stream(id).cloned()
}

fn send(app: &App, id: Uuid, command: Command) {
    if let Some(mover) = app.controls.movers.borrow().get(&id) {
        mover.send(command);
    }
}

/// The camera whose sound plays, or would if it weren't muted.
fn sound_target(app: &App) -> Option<Uuid> {
    let ui = app.ui()?;
    let follow = app.core.config.borrow().settings.sound.follow_motion;
    sound_camera(
        app.shown_camera(),
        app.controls.pinned.get(),
        ui.get_view() == super::app::MOTION,
        follow,
    )
}

/// Changes a camera's control settings and saves them, without disturbing anything (they are
/// window-only settings).
fn change_controls(app: &App, id: Uuid, change: impl FnOnce(&mut CameraControls)) {
    let mut config = app.core.config.borrow().clone();
    let Some(stream) = config.stream_mut(id) else {
        return;
    };
    let before = stream.controls;
    change(&mut stream.controls);
    if stream.controls == before {
        return;
    }
    if let Err(e) = app.core.save(config) {
        tracing::warn!(error = %e, "could not remember the camera's controls");
    }
}

/// Makes the sound and the pan/tilt follow the camera on show, and shows what they report.
pub(crate) fn sync(app: &App) {
    let Some(ui) = app.ui() else { return };
    let g = ui.global::<CamControls>();
    let c = &app.controls;
    let shown = app.shown_camera();

    // A camera that leaves the screen stops moving.
    if c.shown.get() != shown {
        if let Some(old) = c.shown.get() {
            send(app, old, Command::Stop);
        }
        // One that comes back and wasn't found before (it may have been off) is asked again.
        if let Some(id) = shown
            && let Some(mover) = c.movers.borrow_mut().get_mut(&id)
        {
            mover.look_again(Instant::now());
        }
        c.shown.set(shown);
    }

    sync_ptz(app, &g, shown);
    sync_sound(app, &g, shown);
}

fn sync_ptz(app: &App, g: &CamControls<'_>, shown: Option<Uuid>) {
    let c = &app.controls;
    let stream = shown.and_then(|id| app.core.config.borrow().stream(id).cloned());
    {
        // Cameras that were removed, changed address or login, or had the controls turned off.
        let config = app.core.config.borrow();
        c.movers.borrow_mut().retain(|id, mover| {
            config
                .stream(*id)
                .is_some_and(|s| s.controls.ptz && Key::of(s).as_ref() == Some(&mover.key))
        });
    }
    let wanted = stream
        .as_ref()
        .filter(|s| s.controls.ptz)
        .and_then(|s| Some((s.id, Key::of(s)?)));
    let Some((id, key)) = wanted else {
        set_ptz(g, PTZ_NONE, "", false, &[], "");
        return;
    };
    let status = {
        let Some(runtime) = app.core.runtime() else {
            return;
        };
        c.movers
            .borrow_mut()
            .entry(id)
            .or_insert_with(|| Mover::start(&runtime, key))
            .status()
    };
    let note = status.note(Instant::now()).to_owned();
    match &status.state {
        PtzState::Looking => set_ptz(g, PTZ_LOOKING, "", false, &[], &note),
        PtzState::Absent => set_ptz(g, PTZ_NONE, "", false, &[], ""),
        PtzState::Failed(why) => set_ptz(g, PTZ_FAILED, why, false, &[], &note),
        PtzState::Ready { can_zoom, presets } => {
            set_ptz(g, PTZ_READY, "", *can_zoom, presets, &note);
        }
    }
    // Remember the port ONVIF was found on, so the next start doesn't search for it.
    if let (Some(port), Some(s)) = (status.port, &stream)
        && s.controls.onvif_port.is_none()
    {
        if let Some(mover) = c.movers.borrow_mut().get_mut(&id) {
            mover.key.port = Some(port);
        }
        change_controls(app, id, |controls| controls.onvif_port = Some(port));
    }
}

fn set_ptz(
    g: &CamControls<'_>,
    state: i32,
    note: &str,
    zoom: bool,
    presets: &[String],
    status: &str,
) {
    if g.get_ptz_state() != state {
        g.set_ptz_state(state);
    }
    if g.get_ptz_note() != note {
        g.set_ptz_note(note.into());
    }
    if g.get_can_zoom() != zoom {
        g.set_can_zoom(zoom);
    }
    if g.get_status() != status {
        g.set_status(status.into());
    }
    let same = g
        .get_presets()
        .iter()
        .map(String::from)
        .eq(presets.iter().cloned());
    if !same {
        let names: Vec<SharedString> = presets.iter().map(SharedString::from).collect();
        g.set_presets(ModelRc::new(VecModel::from(names)));
    }
}

fn sync_sound(app: &App, g: &CamControls<'_>, shown: Option<Uuid>) {
    let c = &app.controls;
    let (stream, output, target) = {
        let config = app.core.config.borrow();
        // Nothing on show: no sound either, whatever was pinned.
        let target = shown.and_then(|_| sound_target(app));
        (
            shown.and_then(|id| config.stream(id).cloned()),
            config.settings.sound.output.clone(),
            target.and_then(|id| config.stream(id).cloned()),
        )
    };
    let offered = stream.as_ref().is_some_and(|s| s.controls.sound);
    if g.get_sound() != offered {
        g.set_sound(offered);
    }
    let muted = c.muted.get();
    if g.get_muted() != muted {
        g.set_muted(muted);
    }

    // Who should be heard now.
    let playing = target
        .filter(|s| !muted && s.controls.sound)
        .and_then(|s| Some((app.core.audio(s.id)?, s)));
    {
        let mut listener = c.listener.borrow_mut();
        // The same camera, the same tap (a rebuilt camera has a new one) and the same output.
        let unchanged = match (listener.as_ref(), playing.as_ref()) {
            (None, None) => true,
            (Some(l), Some((tap, s))) => l.id == s.id && l.tap.same(tap) && l.output == output,
            _ => false,
        };
        if !unchanged {
            // Stop the old one before the new one connects.
            listener.take();
            if let (Some((tap, s)), Some(runtime)) = (playing.as_ref(), app.core.runtime()) {
                tracing::info!(camera = %s.name, "camera sound: on");
                *listener = Some(Listener::start(
                    runtime,
                    s.id,
                    tap.clone(),
                    &output,
                    s.controls.volume,
                ));
            }
        }
    }

    // The slider shows the volume of the camera that is (or would be) heard. It is only set
    // when that camera changes: in between it is the user's.
    let heard = playing.as_ref().map(|(_, s)| s).or(stream.as_ref());
    if let Some(s) = heard
        && c.volume_of.get() != Some(s.id)
    {
        c.volume_of.set(Some(s.id));
        g.set_volume(f32::from(s.controls.volume.min(CameraControls::MAX_VOLUME)));
    }

    let listener = c.listener.borrow();
    let (state, note, level) = match listener.as_ref().map(|l| (l.state(), l.level())) {
        None => (SOUND_OFF, String::new(), 0.0),
        Some((SoundState::Connecting, _)) => (SOUND_CONNECTING, String::new(), 0.0),
        Some((SoundState::Playing(format), level)) => (SOUND_PLAYING, format, level),
        Some((SoundState::Failed { text, .. }, _)) => (SOUND_FAILED, text, 0.0),
    };
    if g.get_sound_state() != state {
        g.set_sound_state(state);
    }
    if g.get_sound_note() != note.as_str() {
        g.set_sound_note(note.into());
    }
    if (g.get_level() - level).abs() > 0.01 {
        g.set_level(level);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_follow_the_speed_and_the_swaps() {
        let mut controls = CameraControls {
            speed: 5,
            ..CameraControls::default()
        };
        assert_eq!(velocity(&controls, -1, 0, 0), (-0.5, 0.0, 0.0));
        assert_eq!(velocity(&controls, 0, 1, 1), (0.0, 0.5, 0.5));
        controls.swap_pan = true;
        controls.swap_tilt = true;
        controls.speed = 10;
        assert_eq!(velocity(&controls, -1, 1, -1), (1.0, -1.0, -1.0));
        // Out-of-range settings from a hand-edited file are limited.
        controls.speed = 200;
        assert_eq!(velocity(&controls, 3, 0, 0).0, -1.0);
        controls.speed = 0;
        assert!((velocity(&controls, 1, 0, 0).0 + 0.1).abs() < 1e-6);
    }

    #[test]
    fn sound_goes_with_the_picture_unless_pinned_in_the_motion_view() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        assert_eq!(sound_camera(Some(a), Some(b), false, false), Some(a));
        assert_eq!(sound_camera(Some(a), Some(b), true, true), Some(a));
        assert_eq!(sound_camera(Some(a), Some(b), true, false), Some(b));
        assert_eq!(sound_camera(Some(a), None, true, false), Some(a));
        assert_eq!(sound_camera(None, Some(b), true, false), None);
    }
}
