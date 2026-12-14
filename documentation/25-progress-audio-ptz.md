# 25 — Progress: camera sound and pan/tilt

Date: 2026-12-14. Continues [24](24-progress-motion-mode.md). Adds controls on the picture of
the camera on show: its sound, and moving it over ONVIF. Built and run on Linux against a
local test stream with sound and a fake ONVIF camera; §7 lists what still needs a person and
a real camera.

## 1. What Carl asked for

| Question | Answer |
|---|---|
| Which cameras? | Tapo C210 first, but built on the standards (RTSP audio, ONVIF PTZ), so other brands work the same way. |
| Where are the controls? | A bar along the bottom of the picture in the Single and Motion views (and full screen). The arrows are a round, see-through pad on the picture itself. |
| Which login? | The stream's own user name and password (on a Tapo: the camera account made in its app). |
| Out of scope | Talking back through the camera, Tapo-only functions (privacy mode, tracking), sound into a virtual microphone. |

The design is on a canvas: <https://claude.ai/artifact/B6fbRRfB9LueDdVd3V4D8n>. One thing was
built differently: the per-camera settings are in their own **Sound and movement...** dialog
(opened from the stream dialog, like **Picture...**) instead of two more sections in the
stream dialog, which is already as tall as the smallest window.

## 2. Settings and config

- **Per camera** (`StreamConfig::controls`, `CameraControls`, written only when not the
  default): `sound` and `ptz` (both on), `volume` (70), `onvif_port` (none: found by the
  app), `speed` (5 of 10), `swap_pan`, `swap_tilt`.
- **App-wide** (`AppSettings::sound`, `SoundSettings`): `output` (empty: the system's default
  device), `start_muted` (on), `follow_motion` (on).
- **Window-only**, like `motion`: `StreamConfig::same_camera` ignores `controls`, so saving
  the volume or the port ONVIF was found on never rebuilds a camera.

## 3. Sound

- **On the video session** (`rtspcam_pipeline::audio`, `AudioTap`): superseded design, see
  the follow-up at the end. The sound first had an audio-only session of its own; it now
  rides on the camera's video session.
- **Formats:** G.711 A-law and µ-law and uncompressed 16-bit (`AudioCodec`), decoded here.
  AAC and the others need a decoder library; the bar says "The camera's sound format (AAC)
  can't be played yet". A camera with no audio track says "This camera sends no sound".
- **Playing** (`src/ui/sound.rs`, `Listener`): a thread per listener opens the output
  (`rtspcam_audio::Playback`, which must stay on its thread), then decodes, applies the
  volume (squared, so the slider feels even), measures the level for the meter and pushes
  20 ms blocks through `Converter` into a `BlockQueue` that holds at most 300 ms, so what is
  heard stays live. A dropped session connects again after 3 s.
- **Which camera:** the one on show (`App::shown_camera`: Single or Motion view, the window
  visible). Mute is one switch for every camera and starts as `start_muted` says. With
  `follow_motion` off, the Motion view keeps the sound on the camera it was turned on for.
  The grid, the Discord tab and a hidden window have no sound.
- **Feature:** `rtspcam-app`'s new `sound` feature (default on) pulls in `rtspcam-audio`;
  without it the listener only reports that the build has no sound.

## 4. Pan and tilt

- **`rtspcam_onvif::PtzCamera`** (`ptz.rs`): `find` tries the ports in turn (a quick TCP
  connect first, so closed ports cost nothing), reads the camera's clock offset, the media
  and PTZ service addresses (`GetCapabilities`, else `GetServices`) and takes the first
  profile with a `PTZConfiguration`. Then `start_move` (`ContinuousMove`), `stop`,
  `presets`, `goto_preset`, `save_preset` (`SetPreset`). Zoom is offered when the
  configuration names a zoom space. No profile that can move is `OnvifError::NoPtz`.
- **`Mover`** (`src/ui/ptz.rs`): one task per camera that has been on show. It looks for the
  camera once, then carries out commands from the controls; a movement nobody stops ends
  after 20 s. The port ONVIF was found on is saved to the camera's settings.
- **What shows when:** ready: the pad, **Positions**, and zoom buttons if the camera has
  zoom. No pan/tilt, or (port left to the app) no ONVIF at all: no pad, and nothing is
  reported, since most cameras can't turn. A port that was typed in but doesn't answer, or
  a rejected login: the pad greyed out, with the reason and **Retry**. A camera that wasn't
  found is asked again when it comes back on show, at most once a minute.
- **Saved positions** are the camera's own (ONVIF presets): the list is read from the
  camera, and **Save this position** adds "Position N". Renaming and deleting stay in the
  camera's own app.

## 5. The window

- `ui/controls.slint`: the `CamControls` global (state in, commands out) and
  `ControlsLayer`, used by the Single view's picture, the Motion view's picture and
  `FullscreenLayer`. It shows while the mouse moves over the picture and hides after 3 s
  (in full screen it follows the name bar); it stays while the mouse is on a control, the
  positions menu is open or the camera moves. The pad shrinks on a small picture.
- Keys (click the picture first; in full screen they always work): arrows move while held,
  **M** mutes, **1** to **9** go to a saved position.
- The full screen button moved into the bar; a double click on the picture also enters full
  screen. The address chip moved to the top left of the picture.
- `src/ui/controls.rs` runs from the window's 150 ms timer: it starts and drops the
  `Listener` and the `Mover`s and copies their state into `CamControls`.

## 6. Checked

- Unit tests: G.711 against the standard's values, track choice, the PTZ client against a
  fake camera (move, stop, presets, login, address fixing, closed ports), config round
  trips, speeds and swaps.
- Run on Linux (Xvfb, software renderer, ALSA's null device) against mediamtx with an
  ffmpeg stream carrying G.711 sound and a fake ONVIF camera: the pad sent `ContinuousMove`
  and `Stop` on press and release (mouse and arrow keys), positions were listed, gone to and
  saved, an unreachable port showed the reason with Retry, a camera without sound said so,
  the sound played (format and level shown) and followed the volume, and the same worked in
  the Motion view and full screen.

## 7. Not verified (needs a person)

- **A real Tapo C210:** that `ContinuousMove`/`Stop` move it as expected at the default
  speed, whether it lists and saves presets over ONVIF (reports differ by firmware), and
  that its sound is G.711 as shipped.
- **Hearing it:** nobody has listened to the output; the test machine has no sound device.
- **Windows and macOS:** the look of the bar and the pad, WASAPI and CoreAudio output, the
  output device list in Settings.
- **Two sessions on one camera:** that a camera serving video and the extra audio session
  at once stays stable (Tapo cameras allow several RTSP clients).

## Follow-up: sound on Tapo cameras, and the Logs tab (2026-12-14)

On a real Tapo camera the sound session ended with "EOF while expecting response to PLAY".
A first fix (asking again with the video stream set up as well, PR #27) did not help on that
camera, so the cause is still open. To find it:

- A **Logs** tab next to Cameras and Discord shows the latest 2000 log lines since the app
  started (`rtspcam_core::logging::recent`, filled by a third `fmt` layer), with Copy all,
  Clear (the page only; the file keeps everything), Follow and Open logs folder.
  `ui/logs.slint`, `src/ui/logs_tab.rs`.
- The sound connection logs every step at info level: the URL (which never has the password),
  the streams and the whole SDP the camera described, which stream was picked, each SETUP,
  PLAY, and on failure the step, the time since the start and retina's full error with the
  connection and message details. Both attempts (sound only, sound with video) are labelled.

An idea not yet tested: the camera may limit how many RTSP sessions it serves at once, and the
sound session is one more on top of the video. If the logs point that way, the sound should
ride on the video session the app already has instead of a session of its own.

## Follow-up: the sound rides on the video session (2026-12-14)

The log from the real Tapo camera showed the second session being dropped at PLAY both with
the audio stream alone and with video and audio together, a few milliseconds after the
request, while the app's own video session on the same camera played. That is the
single-session behaviour already written down in
[manual/02 §2.5](manual/02-enhancement-report.md) and [06 §5](06-checkpoint-2026-10-09.md):
the camera rejects a second session with `EOF while expecting response to PLAY`.

So the sound no longer has a session of its own:

- `SourceOptions::audio` takes an `AudioTap`. With one, `RtspSource` also sets up the first
  audio stream it can decode and, while somebody listens, decodes each audio frame and sends
  it to the tap. Without listeners the audio frames are dropped undecoded.
- The engine gives every camera one tap for its whole life (`CameraManager::audio`), so it
  survives reconnects. The UI's `Listener` plays from the tap and follows its `TapState`
  (waiting, playing, no sound, refused).
- **Fallback:** if a camera fails at the audio SETUP or at PLAY with the audio stream set
  up, the source connects again for the picture alone, the tap reports `Refused` with the
  camera's error, and the camera is not asked for sound again for 10 minutes (and then only
  when its session is being opened anyway). The picture never depends on the sound.
- `AudioSource` (the separate session, and the "sound with video" retry of PR #27) is gone.

Cost: about 64 kbit/s more on the video connection for cameras with G.711 sound, whether or
not anybody listens. Not checked on the real camera yet; the simulated cases were a normal
camera (plays), one that hangs up at PLAY when audio is set up (picture stays, bar says why)
and one without sound.

### The picture lagged once the session carried sound (2026-12-14)

With two streams set up, retina's default (`InitialTimestampPolicy::Default`) starts each
stream's time from the `rtptime` in the camera's PLAY answer instead of from its first packet,
and fails PLAY when a stream has none. A camera whose `rtptime` is ahead of the packets it
sends makes the picture's times negative (clamped to 0 in `RtspSource::next_frame`), so the
latency cap sees the lag grow and skips to the next key frame every second: a jerky, slow
picture. Reproduced with a proxy that rewrites the PLAY answer (15 resyncs in 14 s, 0 after).
`RtspSource` now plays with `InitialTimestampPolicy::Ignore`, the same timing a video-only
session has. Whether this is what the real Tapo camera did is not confirmed; "too far behind
live; skipping to the next key frame" in the Logs tab is the sign of it.
