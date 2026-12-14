//! The Settings dialog: minimize to tray, start at login, log level, theme, hardware decoding,
//! the Motion view's timing, and where and how the cameras' sound plays.

use std::rc::Rc;
use std::time::Duration;

use rtspcam_core::{LogLevel, MotionSettings, Theme};
use rtspcam_pipeline::decode::{self, HardwareDecoding};
use slint::{ComponentHandle as _, ModelRc, SharedString, Timer, VecModel};

use super::app::App;
use super::generated::{MainWindow, SettingsDialog};
use super::message;

const LEVELS: [(&str, LogLevel); 5] = [
    ("Error", LogLevel::Error),
    ("Warning", LogLevel::Warn),
    ("Info", LogLevel::Info),
    ("Debug", LogLevel::Debug),
    ("Trace", LogLevel::Trace),
];

const THEMES: [(&str, Theme); 3] = [
    ("Same as the system", Theme::System),
    ("Light", Theme::Light),
    ("Dark", Theme::Dark),
];

/// A number of seconds for a spin box.
fn seconds(value: u32) -> i32 {
    i32::try_from(value.min(MotionSettings::MAX_SECONDS)).unwrap_or(0)
}

/// Shows the dialog with the current settings.
pub(crate) fn open(app: &Rc<App>) {
    let Some(ui) = app.ui() else { return };
    let d = ui.global::<SettingsDialog>();
    let current = app.core.config.borrow().settings.clone();
    d.set_minimize_to_tray(current.minimize_to_tray);
    d.set_autostart(current.start_with_windows);
    d.set_autostart_label(app.autostart.label().into());
    d.set_levels(ModelRc::new(VecModel::from(
        LEVELS
            .iter()
            .map(|(name, _)| SharedString::from(*name))
            .collect::<Vec<_>>(),
    )));
    d.set_level(
        LEVELS
            .iter()
            .position(|(_, l)| *l == current.log_level)
            .unwrap_or(2) as i32,
    );
    d.set_themes(ModelRc::new(VecModel::from(
        THEMES
            .iter()
            .map(|(name, _)| SharedString::from(*name))
            .collect::<Vec<_>>(),
    )));
    d.set_theme(
        THEMES
            .iter()
            .position(|(_, t)| *t == current.theme)
            .unwrap_or(0) as i32,
    );
    d.set_hardware_decoding(current.hardware_decoding);
    d.set_motion_hold(seconds(current.motion.hold_seconds));
    d.set_motion_min(seconds(current.motion.min_seconds));
    d.set_start_muted(current.sound.start_muted);
    d.set_follow_motion(current.sound.follow_motion);
    show_outputs(app, &current.sound.output, Vec::new());
    load_outputs(current.sound.output.clone());
    show_hardware(&ui.as_weak());
    d.set_open(true);
}

/// Fills in the hardware decoding line, and checks again shortly while the graphics card is
/// still being looked at.
fn show_hardware(ui: &slint::Weak<MainWindow>) {
    let Some(ui) = ui.upgrade() else { return };
    let d = ui.global::<SettingsDialog>();
    let found = decode::hardware_decoding();
    let available = found.is_available();
    d.set_hardware_available(available);
    d.set_hardware_text(
        match &found {
            HardwareDecoding::Available { .. } => format!("Device: {}", found.describe()),
            _ => found.describe(),
        }
        .into(),
    );
    match found {
        HardwareDecoding::Checking => {
            let weak = ui.as_weak();
            Timer::single_shot(Duration::from_millis(250), move || {
                let open = weak
                    .upgrade()
                    .is_some_and(|ui| ui.global::<SettingsDialog>().get_open());
                if open {
                    show_hardware(&weak);
                }
            });
        }
        // Shown unchecked, but the stored value is kept (see `apply`).
        HardwareDecoding::Unavailable(_) => d.set_hardware_decoding(false),
        HardwareDecoding::Available { .. } => {}
    }
}

/// Fills the "Play through" list: the system's default, then `devices` (id and name). The
/// saved device stays in the list, and chosen, while it isn't plugged in.
fn show_outputs(app: &App, saved: &str, devices: Vec<(String, String)>) {
    let Some(ui) = app.ui() else { return };
    let d = ui.global::<SettingsDialog>();
    let mut ids = vec![String::new()];
    let mut names = vec![SharedString::from("System default")];
    for (id, name) in devices {
        ids.push(id);
        names.push(name.into());
    }
    if !saved.is_empty() && !ids.iter().any(|id| id == saved) {
        ids.push(saved.to_owned());
        names.push("The saved device (not connected)".into());
    }
    let chosen = ids.iter().position(|id| id == saved).unwrap_or(0);
    d.set_outputs(ModelRc::new(VecModel::from(names)));
    d.set_output(chosen as i32);
    *app.sound_outputs.borrow_mut() = ids;
}

/// Asks the OS for the output devices on a worker thread (it can be slow), then fills the
/// list in if the dialog is still open and its choice untouched.
#[cfg(feature = "sound")]
fn load_outputs(saved: String) {
    use rtspcam_audio::DeviceKind;

    use super::app::with_app;
    let spawned = std::thread::Builder::new()
        .name("audio-devices".into())
        .spawn(move || {
            let devices: Vec<(String, String)> = match rtspcam_audio::devices() {
                Ok(devices) => devices
                    .into_iter()
                    .filter(|d| d.kind == DeviceKind::Output)
                    .map(|d| (d.id, d.name))
                    .collect(),
                Err(e) => {
                    tracing::debug!(error = %e, "could not list the audio outputs");
                    return;
                }
            };
            let _ = slint::invoke_from_event_loop(move || {
                with_app(|app| {
                    let Some(ui) = app.ui() else { return };
                    let d = ui.global::<SettingsDialog>();
                    let untouched = app
                        .sound_outputs
                        .borrow()
                        .get(usize::try_from(d.get_output()).unwrap_or(0))
                        .is_some_and(|id| *id == saved);
                    if d.get_open() && untouched {
                        show_outputs(app, &saved, devices);
                    }
                });
            });
        });
    if let Err(e) = spawned {
        tracing::debug!(error = %e, "could not list the audio outputs");
    }
}

#[cfg(not(feature = "sound"))]
fn load_outputs(_saved: String) {}

fn apply(app: &Rc<App>) {
    let Some(ui) = app.ui() else { return };
    let d = ui.global::<SettingsDialog>();
    d.set_open(false);
    let mut config = app.core.config.borrow().clone();
    let current = config.settings.clone();
    let mut settings = current.clone();
    settings.minimize_to_tray = d.get_minimize_to_tray();
    settings.start_with_windows = d.get_autostart();
    settings.log_level = usize::try_from(d.get_level())
        .ok()
        .and_then(|i| LEVELS.get(i))
        .map_or(current.log_level, |(_, l)| *l);
    settings.theme = usize::try_from(d.get_theme())
        .ok()
        .and_then(|i| THEMES.get(i))
        .map_or(current.theme, |(_, t)| *t);
    // Without a usable graphics card the box can't be changed, so the stored value stays (a
    // config moved to a computer with one uses it there).
    if d.get_hardware_available() {
        settings.hardware_decoding = d.get_hardware_decoding();
    }

    let read = |value: i32| {
        u32::try_from(value)
            .unwrap_or(0)
            .min(MotionSettings::MAX_SECONDS)
    };
    settings.motion = MotionSettings {
        hold_seconds: read(d.get_motion_hold()),
        min_seconds: read(d.get_motion_min()),
    };

    settings.sound.start_muted = d.get_start_muted();
    settings.sound.follow_motion = d.get_follow_motion();
    if let Some(id) = app
        .sound_outputs
        .borrow()
        .get(usize::try_from(d.get_output()).unwrap_or(0))
    {
        settings.sound.output = id.clone();
    }

    let autostart_failed = (settings.start_with_windows != current.start_with_windows)
        .then(|| app.autostart.set(settings.start_with_windows).err())
        .flatten();
    config.settings = settings;
    if app.save(config)
        && let Some(e) = autostart_failed
    {
        message::inform(
            app,
            "Settings",
            &format!("Could not change \"{}\": {e}", app.autostart.label()),
        );
    }
}

/// Wires the sheet's callbacks. Called once.
pub(crate) fn connect(app: &Rc<App>) {
    let Some(ui) = app.ui() else { return };
    let d = ui.global::<SettingsDialog>();
    let me = Rc::downgrade(app);
    d.on_ok(move || {
        if let Some(app) = me.upgrade() {
            apply(&app);
        }
    });
    let me = Rc::downgrade(app);
    d.on_cancel(move || {
        if let Some(ui) = me.upgrade().and_then(|app| app.ui()) {
            ui.global::<SettingsDialog>().set_open(false);
        }
    });
}
