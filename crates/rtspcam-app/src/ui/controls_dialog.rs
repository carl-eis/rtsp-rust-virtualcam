//! The "Sound and movement" dialog: whether a camera's sound and pan/tilt controls are shown
//! on its picture, where its ONVIF service is, and how the arrows move it.

use std::rc::Rc;
use std::sync::atomic::Ordering;

use rtspcam_core::CameraControls;
use rtspcam_onvif::{Credentials, OnvifError, PtzCamera};
use slint::{ComponentHandle as _, SharedString};

use super::app::{App, with_app};
use super::generated::ControlsDialog;
use super::ptz::{Key, failure_text};

/// What happens with the settings when OK is pressed.
pub(crate) type OnOk = Box<dyn FnOnce(&Rc<App>, CameraControls)>;

/// The camera the dialog is for, as the stream form describes it: for the test.
pub(crate) struct Camera {
    pub(crate) host: String,
    pub(crate) username: String,
    pub(crate) password: String,
}

pub(crate) struct State {
    /// Carries what the dialog doesn't show (the volume).
    base: CameraControls,
    camera: Camera,
    on_ok: Option<OnOk>,
}

/// Shows the dialog with `current` filled in.
pub(crate) fn open(app: &Rc<App>, current: CameraControls, camera: Camera, on_ok: OnOk) {
    let Some(ui) = app.ui() else { return };
    let d = ui.global::<ControlsDialog>();
    d.set_sound(current.sound);
    d.set_ptz(current.ptz);
    d.set_onvif_port(
        current
            .onvif_port
            .map(|p| p.to_string())
            .unwrap_or_default()
            .into(),
    );
    d.set_speed(f32::from(current.speed.clamp(1, CameraControls::MAX_SPEED)));
    d.set_swap_pan(current.swap_pan);
    d.set_swap_tilt(current.swap_tilt);
    d.set_testing(false);
    d.set_test_text(SharedString::default());
    d.set_test_ok(false);
    d.set_error(SharedString::default());
    // A late answer from an earlier test is ignored.
    app.test_generation.fetch_add(1, Ordering::SeqCst);
    *app.controls_dialog.borrow_mut() = Some(State {
        base: current,
        camera,
        on_ok: Some(on_ok),
    });
    d.set_open(true);
}

/// The port as typed: `Ok(None)` when left empty.
pub(crate) fn parse_port(text: &str) -> Result<Option<u16>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    match text.parse::<u16>() {
        Ok(port) if port > 0 => Ok(Some(port)),
        _ => Err("The ONVIF port must be a number from 1 to 65535, or empty.".to_owned()),
    }
}

/// The settings the sheet describes, or what is wrong with them.
fn read(d: &ControlsDialog<'_>, base: CameraControls) -> Result<CameraControls, String> {
    Ok(CameraControls {
        sound: d.get_sound(),
        ptz: d.get_ptz(),
        onvif_port: parse_port(&d.get_onvif_port())?,
        speed: d
            .get_speed()
            .round()
            .clamp(1.0, f32::from(CameraControls::MAX_SPEED)) as u8,
        swap_pan: d.get_swap_pan(),
        swap_tilt: d.get_swap_tilt(),
        ..base
    })
}

/// What a test found, for the line under the port: "Pan and tilt found on port 2020 · 3 saved
/// positions · no zoom".
pub(crate) fn found_text(port: u16, presets: Option<usize>, zoom: bool) -> String {
    let positions = match presets {
        None => "saved positions not offered".to_owned(),
        Some(0) => "no saved positions yet".to_owned(),
        Some(1) => "1 saved position".to_owned(),
        Some(n) => format!("{n} saved positions"),
    };
    let zoom = if zoom { "zoom" } else { "no zoom" };
    format!("Pan and tilt found on port {port} · {positions} · {zoom}")
}

/// "Test": asks the camera for its pan and tilt, as the dialog and the stream form describe
/// it now.
fn start_test(app: &Rc<App>) {
    let Some(ui) = app.ui() else { return };
    let d = ui.global::<ControlsDialog>();
    let port = match parse_port(&d.get_onvif_port()) {
        Ok(port) => port,
        Err(message) => {
            d.set_error(message.into());
            return;
        }
    };
    d.set_error(SharedString::default());
    let key = {
        let state = app.controls_dialog.borrow();
        let Some(state) = state.as_ref() else { return };
        let camera = &state.camera;
        Key {
            host: camera.host.clone(),
            port,
            credentials: (!camera.username.is_empty()).then(|| Credentials {
                username: camera.username.clone(),
                password: camera.password.clone(),
            }),
        }
    };
    if key.host.is_empty() {
        d.set_test_ok(false);
        d.set_test_text("Fill in the camera's address first.".into());
        return;
    }
    let Some(runtime) = app.core.runtime() else {
        return;
    };
    d.set_testing(true);
    d.set_test_ok(false);
    d.set_test_text("Asking the camera...".into());

    let generation = app.test_generation.fetch_add(1, Ordering::SeqCst) + 1;
    let current = app.test_generation.clone();
    runtime.spawn(async move {
        let ports = match key.port {
            Some(port) => vec![port],
            None => CameraControls::USUAL_ONVIF_PORTS.to_vec(),
        };
        let found = PtzCamera::find(&key.host, &ports, key.credentials.as_ref()).await;
        let (ok, text, port) = match found {
            Ok(camera) => {
                let presets = camera.presets().await.ok().map(|p| p.len());
                (
                    true,
                    found_text(camera.port(), presets, camera.can_zoom()),
                    Some(camera.port()),
                )
            }
            Err(OnvifError::NoPtz) => (
                false,
                "The camera answers ONVIF, but says it can't pan or tilt.".to_owned(),
                None,
            ),
            Err(e) => (false, failure_text(&e, &key), None),
        };
        let _ = slint::invoke_from_event_loop(move || {
            if current.load(Ordering::SeqCst) != generation {
                return; // the dialog was closed or tested again
            }
            with_app(|app| {
                let Some(ui) = app.ui() else { return };
                let d = ui.global::<ControlsDialog>();
                d.set_testing(false);
                d.set_test_ok(ok);
                d.set_test_text(text.into());
                // The port that worked goes in the field, when it was left to the app.
                if let Some(port) = port
                    && d.get_onvif_port().trim().is_empty()
                {
                    d.set_onvif_port(port.to_string().into());
                }
            });
        });
    });
}

fn close(app: &App) {
    if let Some(ui) = app.ui() {
        ui.global::<ControlsDialog>().set_open(false);
    }
    app.test_generation.fetch_add(1, Ordering::SeqCst);
    app.controls_dialog.borrow_mut().take();
}

/// Wires the sheet's callbacks. Called once.
pub(crate) fn connect(app: &Rc<App>) {
    let Some(ui) = app.ui() else { return };
    let d = ui.global::<ControlsDialog>();

    let me = Rc::downgrade(app);
    d.on_test(move || {
        if let Some(app) = me.upgrade() {
            start_test(&app);
        }
    });

    let me = Rc::downgrade(app);
    d.on_ok(move || {
        let Some(app) = me.upgrade() else { return };
        let Some(ui) = app.ui() else { return };
        let d = ui.global::<ControlsDialog>();
        let Some(base) = app.controls_dialog.borrow().as_ref().map(|s| s.base) else {
            return;
        };
        match read(&d, base) {
            Ok(controls) => {
                let on_ok = app
                    .controls_dialog
                    .borrow_mut()
                    .as_mut()
                    .and_then(|s| s.on_ok.take());
                close(&app);
                if let Some(on_ok) = on_ok {
                    on_ok(&app, controls);
                }
            }
            Err(message) => d.set_error(message.into()),
        }
    });

    let me = Rc::downgrade(app);
    d.on_cancel(move || {
        if let Some(app) = me.upgrade() {
            close(&app);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_as_typed() {
        assert_eq!(parse_port("  "), Ok(None));
        assert_eq!(parse_port(" 2020 "), Ok(Some(2020)));
        assert!(parse_port("0").is_err());
        assert!(parse_port("70000").is_err());
        assert!(parse_port("http").is_err());
    }

    #[test]
    fn test_results_read_well() {
        assert_eq!(
            found_text(2020, Some(3), false),
            "Pan and tilt found on port 2020 · 3 saved positions · no zoom"
        );
        assert_eq!(
            found_text(80, Some(1), true),
            "Pan and tilt found on port 80 · 1 saved position · zoom"
        );
        assert!(found_text(80, None, false).contains("saved positions not offered"));
        assert!(found_text(80, Some(0), false).contains("no saved positions yet"));
    }
}
