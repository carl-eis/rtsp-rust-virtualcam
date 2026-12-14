# RTSP Cam

Use your IP cameras as webcams. RTSP Cam takes RTSP streams from IP cameras, NVRs or
`mediamtx` and turns each one into a camera (for example "Front Door") that Discord, Teams,
Zoom, OBS, browsers and the Windows Camera app can pick like any webcam.

**Why:** call and streaming apps only list webcams, not network cameras. RTSP Cam bridges the
two without a kernel driver on Windows 11 (it uses the Media Foundation virtual camera API), and
the cameras exist only while the app is running.

![RTSP Cam showing a live camera with its virtual camera, source and latency](screenshots/main-window.png)

![The grid view with nine live cameras](screenshots/grid-view.png)

## Quickstart

**1. Install.** Download the latest package from
[Releases](https://github.com/carl-eis/rtsp-rust-virtualcam/releases):

| OS | Package | Install |
|---|---|---|
| Windows 11 | `RtspCam-<version>-setup.exe` | Run it (asks for admin once). |
| Debian 12+, Ubuntu 22.04+ | `rtspcam_<version>-1_amd64.deb` | `sudo apt install ./rtspcam_<version>-1_amd64.deb` |
| Fedora | `rtspcam-<version>-1.x86_64.rpm` | Enable [RPM Fusion](https://rpmfusion.org/), `sudo dnf install akmod-v4l2loopback`, then `sudo dnf install ./rtspcam-<version>-1.x86_64.rpm` |

macOS has no package yet; [build from source](#building-from-source) (streams preview, but
don't become cameras yet).

**2. Add a camera.** Start RTSP Cam and click **Add**. Enter the camera's IP address,
user name and password (the **Camera brand** box fills in the port and path for common brands),
click **Test connection**, then **OK**. The live picture appears in the window.

Or click **Find** to list the ONVIF cameras on your network, pick one, enter its login,
click **Get streams** and choose the main or sub stream.

![The Find cameras dialog listing two cameras](screenshots/find-cameras.png)

**3. Use it.** Pick the camera by its stream name in Discord, OBS, your browser, etc. Restart an
app that was already open so it sees the new camera.

## Status

Early development; version 1.11.1.

| | Windows 11 | Linux | macOS |
|---|---|---|---|
| App, stream list, live preview, dialogs, tray | yes | yes (tray needs a StatusNotifierItem host) | builds and passes its tests in CI; **not yet run** |
| Virtual cameras | yes (checked through Frame Server; not yet confirmed in call apps) | yes, with [v4l2loopback](#virtual-cameras-on-linux); checked with ffmpeg and v4l2-ctl, not yet in browsers or call apps | not yet |
| Decoding | H.264, H.265 (with the HEVC extension), MJPEG; H.264 and H.265 on the graphics card when it can | H.264 only (OpenH264) | H.264 only (OpenH264) |
| Passwords in the config | DPAPI | key in Secret Service, or a private key file | key in Keychain, or a private key file |
| Start at login | Run key | XDG autostart | LaunchAgent |
| Package | Inno Setup installer (not yet tried on a clean PC) | `.deb`, `.rpm` | none |
| Discord tab (a bot sends a device's sound to a voice channel and plays the channel) | logging in, joining (with DAVE) and following checked against Discord; **not yet heard by a person** | builds; not yet run | builds; not yet run |

Not built yet: the rest of the hardening (soak tests, compatibility matrix, fuzzing, crash
reports; [08.1 §7](documentation/08.1-Plan-Phase-8.md#7-the-rest-of-phase-8-in-short)),
and macOS virtual cameras ([11](documentation/11-virtual-cameras-linux-macos-plan.md)). The
[documentation index](documentation/00-index.md) has the plans, progress records and the list
of checks that still need a person.

## Features

- **Camera brand presets:** the port and path for Hikvision, Dahua, Amcrest, Reolink, Tapo,
  UniFi Protect, Axis and Foscam.
- **Single and grid views:** look at one camera with its details, or at a grid of 4, 9, 12 or
  16 live cameras a page; click a camera in the grid to open it. On-demand cameras on the
  open page connect while the grid is showing.
- **Motion view:** shows one camera and switches to another when the app sees motion in it.
  Tick **Use in Motion mode** (and set its sensitivity) on the cameras to watch; only those
  connect while the view is open. It stays on a moving camera, then holds for a while after
  the motion stops (10 s; **Settings** has the hold and the least time on a camera). With no
  motion it stays on the last camera and says when it last moved. Detection compares the
  pictures in the app, so it works with any camera. The virtual cameras don't follow it.
- **Full screen:** the button on the picture (or in the grid's toolbar) fills the screen with
  the camera, the Motion view or the grid. Escape, F11 or a double click leaves; moving the
  mouse shows the name for a few seconds.
- **Controls on the picture** (Single and Motion views, and full screen): move the mouse
  over the picture and a bar appears along the bottom; it hides after 3 seconds.
  - **Sound:** the speaker button turns the camera's sound on, with a volume slider and a
    level meter. Sound starts muted and plays only for the camera on show (in the Motion
    view it follows the picture). G.711 and uncompressed sound play; a camera set to AAC is
    told apart and not played yet. The sound comes over the same connection as the
    picture, so cameras that allow only one connection (Tapo ones) work too.
  - **Pan and tilt:** a camera that can turn (ONVIF PTZ, for example a Tapo C210 on port
    2020) gets a round pad of arrows on the picture: hold an arrow to move, let go to stop.
    **Positions** lists the camera's saved positions and saves the current one. Cameras
    with zoom get plus and minus beside the pad. The same user name and password as the
    stream are used.
  - **Keyboard** (click the picture first): the arrow keys move, **M** mutes, **1** to **9**
    go to a saved position.
  - **Sound and movement...** in the stream dialog turns either off for a camera, sets the
    ONVIF port (empty: the app tries 2020, 80, 8000 and 8899), the speed, and swaps the
    arrows for a camera mounted upside down. **Settings** has the output device.
- **ONVIF discovery:** **Find** scans the network and reads each camera's streams.
- **Picture options** (**Picture...** in the stream dialog): rotate, flip, crop, show the name or
  the time, and choose what apps see when the stream drops (a "no signal" picture or the last
  frame).
- **Output size and rate:** 1920×1080, 1280×720 or 640×480 at 60, 30 or 15 fps, or **Source**:
  the camera's own picture size (for example a 4:3 or 1440p camera, up to 4096×2160), learned
  on the first connection. On Windows each camera offers apps every fixed size and rate (plus
  the camera's size for Source), the stream's choice first; on Linux the device has the
  stream's choice. The stream details say when the
  camera sends fewer frames than the output rate (apps then see some pictures twice).
- **On demand:** a stream can connect only while an app uses its camera.
- **Import / export** (**Export / Import streams** in the **...** menu) to move streams between PCs
  (passwords are not included).
- **Tray:** `--minimized` starts in the tray, `--headless` runs without a window (Ctrl+C quits).
- **Discord tab:** a Discord bot that sends any audio input (a microphone, VB-Cable, a line
  input, or on Windows what the PC plays) into a voice channel, with a noise gate, a level meter
  and mute (also in the tray), and can play the channel on your speakers. Per server it can
  join a channel after logging in or follow a person from channel to channel; in stage
  channels it asks to speak. Starts muted; nothing runs until you log in. Setup:
  [documentation/manual/discord.md](documentation/manual/discord.md).
- **Hardware decoding** (Windows): H.264 and H.265 are decoded on the graphics card when it can,
  and pictures are shrunk there to the size apps ask for. **Settings** shows the card and can
  turn it off; the stream details say `D3D11` when it is used. About 5 % of one CPU core per
  1080p camera instead of 30–90 % ([14](documentation/14-progress-phase-8.md)).

## Virtual cameras on Linux

The cameras are [v4l2loopback](https://github.com/v4l2loopback/v4l2loopback) devices: a kernel
module that makes `/dev/videoN` devices which RTSP Cam writes to and other apps read like a
webcam.

The `.deb` also installs `v4l2loopback-dkms`, which apt pulls in as a recommended package (on
Ubuntu it's in `universe`); on Fedora it comes from RPM Fusion as `akmod-v4l2loopback`. Both
packages add:

- `rtspcam-v4l2loopback.service`, which loads the module at boot with the right options for its
  version (the install runs it once too, so no reboot is needed unless Secure Boot is on).
- A udev rule (`70-rtspcam.rules`) that lets the logged-in user add and remove v4l2loopback
  devices, so each stream gets a camera named after it.

**What you get depends on the v4l2loopback version** (`modinfo -F version v4l2loopback`;
empty means 0.12):

| Version | Distros | Cameras |
|---|---|---|
| 0.13 and later | Debian 13 (0.15.0), Ubuntu 26.04 (0.15.3); rolling distros usually | One per stream, named after it, added and removed with the stream. On-demand streams connect only while an app uses the camera. |
| 0.12 | Ubuntu 22.04 and 24.04, Debian 12 (all 0.12.7) | Four devices made at boot, "RTSP Cam 1" to "RTSP Cam 4"; streams take them in turn, so names don't follow the streams, and at most four streams become cameras. On-demand streams run whenever their camera exists. |

**If the status line says the module is missing or not loaded:**

- *Kernel headers:* DKMS builds the module for the running kernel and needs its headers
  (`linux-headers-$(uname -r)`; desktop installs normally have them).
- *Secure Boot:* an unsigned DKMS module only loads once its key is enrolled. Ubuntu asks for a
  password while installing `v4l2loopback-dkms` and shows the enrolment screen (MOK) at the next
  boot; enter that password there. Until then `sudo modprobe v4l2loopback` fails with "Key was
  rejected by service".
- *Kernel updates:* DKMS rebuilds the module for each new kernel; if that fails there are no
  cameras until it is fixed (`sudo dkms status`).
- *Without the package* (built from source): install v4l2loopback yourself and load it with
  `sudo modprobe v4l2loopback exclusive_caps=1`. Without the udev rule only root may add
  devices, so with 0.13+ create them by hand
  (`sudo v4l2loopback-ctl add -x 1 -n "Front Door" /dev/video10`, named like the stream; RTSP
  Cam uses a free device with its stream's name), or run
  `sudo installer/linux/rtspcam-v4l2loopback` from this repository after `sudo modprobe -r
  v4l2loopback`.

Apps only list a camera while RTSP Cam is running (the devices are "exclusive caps": they show
up as cameras only while something writes to them). Browsers and Discord may need a restart to
see a camera added while they were open.

## Building from source

### Requirements

All OSes:

- [Rust](https://rustup.rs/) 1.92 or later. The toolchain is pinned in `rust-toolchain.toml`,
  and rustup installs it automatically.
- A C and C++ compiler (OpenH264 is built from source).
- [CMake](https://cmake.org/) on `PATH` (or in the `CMAKE` variable): libopus, for the Discord
  tab, is built from source. Visual Studio's C++ workload includes one
  (`...\Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe`). To build without
  the Discord tab (and without CMake): `cargo build -p rtspcam-app --no-default-features`.

Windows:

- Windows 11 (build 22000 or later) for the virtual cameras.
- **Visual Studio Build Tools** with the *Desktop development with C++* workload (MSVC
  linker and Windows SDK):

  ```powershell
  winget install Microsoft.VisualStudio.2022.BuildTools --override "--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
  ```

Linux (checked on Debian bookworm):

- Build: `build-essential`, `pkg-config`, `cmake`, `libfontconfig1-dev` (Slint's font lookup
  links fontconfig) and `libasound2-dev` (audio for the Discord tab); no other GUI `-dev`
  packages are needed.
- Run: the X11 or Wayland client libraries, loaded at run time. On a minimal X11 system:
  `libx11-6 libx11-xcb1 libxcursor1 libxrandr2 libxi6 libxkbcommon-x11-0`, plus fonts
  (`fonts-dejavu-core`) and OpenGL (`libgl1 libegl1`; without it Slint draws in software).
- Optional: a Secret Service (GNOME Keyring, KWallet) for passwords; without one the key is
  kept in a file only you can read. A StatusNotifierItem host for the tray (KDE; GNOME needs
  the AppIndicator extension). An XDG desktop portal for the Import/Export file dialogs.
- v4l2loopback for the cameras ([above](#virtual-cameras-on-linux)).

macOS:

- Xcode Command Line Tools.

Optional everywhere:

- [mise](https://mise.jdx.dev/) for the task shortcuts below.
- `mediamtx` + `ffmpeg`, or Docker, for the [test RTSP server](tools/test-rtsp/README.md).

### Run the app

```sh
cargo run -p rtspcam-app                 # debug build, opens the window
```

On Windows, run the commands from the repository root in PowerShell.

> If you build from Git Bash, its `/usr/bin/link` can shadow MSVC's `link.exe`. Build
> from PowerShell or a *Developer PowerShell for VS* prompt instead.

**Windows: register the camera DLL** (one-time, needs admin). Without this the preview works
but each camera shows "Access is denied":

```powershell
cargo build -p rtspcam-cli -p rtspcam-vcam
./tools/vcam/install-dev.ps1             # asks for elevation (UAC)
```

Rebuild and re-run the script after changing the DLL. `./tools/vcam/install-dev.ps1 -Uninstall`
removes it.

### Release build and packages

```sh
cargo build -p rtspcam-app --release     # -> target/release/rtspcam (rtspcam.exe on Windows)
```

On Windows the release build is a windowed app (no console) with the manifest embedded, and
the exe is self-contained apart from `rtspcam_vcam.dll`, which is built with
`cargo build -p rtspcam-vcam --release` and registered with
`./tools/vcam/install-dev.ps1 -Configuration release`.

The Windows installer needs [Inno Setup 6](https://jrsoftware.org/isinfo.php)
(`winget install JRSoftware.InnoSetup`):

```powershell
./tools/installer/build.ps1             # -> installer\out\RtspCam-<version>-setup.exe
```

It installs to `C:\Program Files\RtspCam`, registers the virtual camera DLL, and removes both on
uninstall (your config is kept). Pushing a `v*` tag builds the installer, `.deb` and `.rpm` in
CI and attaches them to a GitHub release; see [08](documentation/08-progress-phase-7.md) for
signing and [13](documentation/13-progress-phase-l.md) for the Linux packages.

### Build and test

```sh
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

The same commands work on Linux and macOS; the Windows-only crates (`rtspcam-vcam`,
`rtspcam-vcam-mgr`) build as empty crates there. CI runs them on all three OSes.

Or with mise: `mise run test`, `mise run lint`, `mise run ci`.

### Layout

```
crates/
  rtspcam-core/       config model (JSON), Protocol + URL builder, encrypted secrets, validation,
                      atomic save, migrations, file watching, logging, shared constants
  rtspcam-ipc/        app ↔ virtual camera frame protocol, over any byte stream; placeholder pictures
  rtspcam-pipeline/   RTSP ingest (retina), OpenH264 decoding, scaling, frame bus, reconnects
  rtspcam-onvif/      ONVIF: WS-Discovery scan, GetProfiles / GetStreamUri
  rtspcam-platform/   everything OS-specific, behind traits: virtual cameras, secrets,
                      autostart, single instance, frame transport, MF decoder (and D3D11)
                      (windows/, linux/, macos/, unix/)
  rtspcam-engine/     camera manager, preview, status, stream form, overlay (portable)
  rtspcam-audio/      audio devices, capture/playback at 48 kHz stereo, resampling, gate, meter
  rtspcam-discord/    the Discord bot: serenity gateway + songbird voice (DAVE), session state
  rtspcam-app/        rtspcam: the Slint desktop app (ui/*.slint + src/ui/)
  rtspcam-cli/        rtspcam-cli: developer tool (`vcam` subcommand Windows-only)
  rtspcam-vcam/       rtspcam_vcam.dll: the Media Foundation custom media source (Windows)
  rtspcam-vcam-mgr/   safe wrapper over MFCreateVirtualCamera (Windows)
tools/test-rtsp/      mediamtx + ffmpeg test streams
tools/vcam/           developer install of the media source DLL
tools/installer/      builds the Windows installer
installer/            Inno Setup script; linux/ has the v4l2loopback service, udev rule, .deb/.rpm files
documentation/        plans and progress records (start at 00-index.md)
```

## Configuration

Everything lives in one JSON file, `config.json`, in the per-user config folder (the Discord
tab keeps its own settings, and the bot token, in `discord.json` next to it):

| | Config | Logs |
|---|---|---|
| Windows | `%APPDATA%\RtspCam\` | `%LOCALAPPDATA%\RtspCam\logs\` |
| Linux | `~/.config/RtspCam/` (`$XDG_CONFIG_HOME`) | `~/.local/share/RtspCam/logs/` |
| macOS | `~/Library/Application Support/RtspCam/` | `~/Library/Application Support/RtspCam/logs/` |

`rtspcam-cli config path` prints it. The format is the same on every OS:

```json
{
  "version": 1,
  "settings": { "start_with_windows": false, "minimize_to_tray": true, "log_level": "info" },
  "streams": [
    {
      "id": "6f1c2d3e-8a4b-4c5d-9e0f-112233445566",
      "name": "Front Door",
      "enabled": true,
      "protocol": "rtsp",
      "host": "192.168.1.50",
      "port": 554,
      "path": "/Streaming/Channels/101",
      "username": "admin",
      "password": "dpapi:AQAAANCMnd8BFdERjHoAwE/Cl+sBAAAA...",
      "transport": "tcp",
      "output": { "width": 1280, "height": 720, "fps": 30 },
      "fit_mode": "letterbox",
      "picture": { "rotate": "90", "show_name": true, "on_disconnect": "freeze_last_frame" },
      "on_demand": true
    }
  ]
}
```

- Every field is optional and has a default. Unknown fields are kept when the file is saved.
  `start_with_windows` is the start-at-login setting on every OS. `theme` is `"system"`
  (default: follow the OS's light or dark mode), `"light"` or `"dark"`; the sun/moon button
  and **Settings** change it. `hardware_decoding` (default `true`)
  decodes on the graphics card when there is one that can; a computer without one ignores it.
- Passwords are encrypted. Windows: DPAPI (current user only), stored as `dpapi:...`. Linux and
  macOS: with a key kept in Secret Service or the Keychain (`keyring:...`), or, if neither is
  available, in a `secret.key` file next to the config that only you can read (`keyfile:...`).
  A password that can't be decrypted (for example a config copied from another PC or OS) is
  kept, and the stream asks you to enter it again. A plain-text password typed into the file
  by hand is encrypted the next time the app saves.
- Saves are atomic, and the previous version is kept as `config.json.bak`.
- Edits made to the file while the app runs are picked up automatically.
- `controls` (per stream, optional) is what the bar on the picture offers: `sound` and `ptz`
  (both default `true`), `volume` (0 to 100), `onvif_port` (left out: found by the app, then
  remembered), `speed` (1 to 10), `swap_pan` and `swap_tilt`. `settings.sound` has `output`
  (empty: the system's default device), `start_muted` and `follow_motion` (both default
  `true`). Like `motion`, these only concern the window: changing them never restarts a
  stream.
- `picture` is optional (all of its fields are too): `rotate` is `"0"`, `"90"`, `"180"` or `"270"`
  clockwise; `crop` is the percentage to cut from each side (`left`, `top`, `right`, `bottom`,
  at most 80 each); `show_name` and `show_time` draw text in the bottom-left corner;
  `on_disconnect` is `"no_signal"` (default) or `"freeze_last_frame"`. Order: crop, rotate, flip,
  text, then scaling to the output size.

## Logs

Logs are written to the logs folder in the table above (rotated daily, 7 files kept);
**Open logs folder** in the **...** menu opens it. Set `RTSPCAM_LOG` to override the level, for example
`RTSPCAM_LOG=debug`. On Windows the camera DLL logs to `%ProgramData%\RtspCam\logs\vcam.log`.

## Developer CLI

```sh
cargo run -p rtspcam-cli -- config path
cargo run -p rtspcam-cli -- config show       # passwords redacted
cargo run -p rtspcam-cli -- config validate
cargo run -p rtspcam-cli -- config add-test-streams
cargo run -p rtspcam-cli -- config export streams.json   # no passwords
cargo run -p rtspcam-cli -- config import streams.json   # new ids, names made unique

./tools/test-rtsp/start.ps1 -Docker -Detach                       # test RTSP server
cargo run -p rtspcam-cli -- probe rtsp://127.0.0.1:8554/h264-720p
cargo run -p rtspcam-cli -- view --all --seconds 30                # every stream in the config
cargo run -p rtspcam-cli -- view rtsp://127.0.0.1:8554/h264-1080p --hardware on   # GPU decoding

# CPU per stage with streams read like cameras (Markdown tables; see documentation/14):
cargo run --release -p rtspcam-cli -- bench rtsp://127.0.0.1:8554/h264-1080p --hardware on
cargo run --release -p rtspcam-cli -- bench rtsp://127.0.0.1:8554/h264-1080p --consumers 2 --pixel rgb32 --pipe

cargo run -p rtspcam-cli -- onvif discover                         # ONVIF cameras on the LAN
cargo run -p rtspcam-cli -- onvif streams 192.168.1.50 -u admin -p secret
cargo run -p rtspcam-cli -- onvif streams 192.168.1.50:2020 --credentials-from "Front Door"

# Windows only (after registering the DLL):
cargo run -p rtspcam-cli -- vcam add --name "Test" --pattern       # a camera until Ctrl+C
cargo run -p rtspcam-cli -- vcam add --name "Front" --stream rtsp://127.0.0.1:8554/h264-720p
```
