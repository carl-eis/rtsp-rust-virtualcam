# 24 — Progress: Motion view and full screen

Date: 2026-12-13. Continues [23](23-progress-ui-redesign.md). Adds a third view next to Single
and Grid, **Motion**, which shows one camera and switches to another when it moves, and full
screen for every view. Built and run on Linux against local test streams; §5 lists what still
needs a person.

## 1. What Carl asked for

Decided with Carl before any code:

| Question | Answer |
|---|---|
| How is motion found? | In the app, by comparing pictures (not the cameras' ONVIF events; those could come later). |
| Which cameras are watched? | Only those ticked **Use in Motion mode**, each with its own sensitivity. Only those connect. |
| Do the virtual cameras follow the Motion view? | No: it is a viewer in the window only. |
| How long does it stay on a camera? | While it moves, then a hold (10 s) before another camera's motion takes over; the hold and a least time on a camera are in Settings. |
| What does it show when nothing moves? | The last camera, with "Last motion 2 min ago". |
| Full screen where? | Single, Motion and Grid (the grid as a whole). Escape or a double click leaves; the name shows while the mouse moves. |

## 2. Settings and config

- **Per camera** (`StreamConfig::motion`, `MotionWatch { watch, sensitivity }`, written only
  when not the default): the stream dialog has **Use in Motion mode** and a **Sensitivity**
  slider (1 to 100, default 50; Low, Medium, High beside it).
- **Window-only:** these never restart a stream or touch its virtual camera. The manager's
  reconcile compares streams with `StreamConfig::same_camera`, which ignores `motion`;
  before, any change to a stream rebuilt its camera.
- **App-wide** (`AppSettings::motion`, `MotionSettings { hold_seconds: 10, min_seconds: 3 }`,
  also written only when changed): two spin boxes under **Motion mode** in Settings, 0 to
  600 s.
- The view is remembered like the others (`window_view` = 2).

## 3. Finding motion (`src/ui/motion.rs`, `Detector`)

- Runs on the preview worker (`src/ui/preview.rs`), which now keeps two kinds of streams
  open: those **shown** and those **watched**. In the Motion view the shown one is the camera
  on show; every ticked, enabled camera is watched. A watched stream that isn't shown asks for
  320×180 pictures, so where the decoder can shrink (hardware decoding on Windows) it does.
- Each watched stream is looked at about 5 times a second (`MOTION_INTERVAL`, 200 ms), and
  only when it has a new picture. The Y plane is reduced to a 32×18 grid of cell averages
  (every second pixel each way).
- A cell has changed when it moved by more than 18 (sensitivity 1) to 6 (100) levels, after
  subtracting the average change of the whole picture, so exposure changes and night vision
  switching aren't motion. The picture moves when the share of changed cells reaches 8 %
  (sensitivity 1) down to 0.15 % (100), evenly spaced on a log scale; 50 needs about 1 %
  (6 cells). It counts as motion after **two looks in a row**, so one damaged picture or a
  key frame doesn't switch the view.
- A stream with no picture (dropped) doesn't move. Changes are logged at debug level
  (`motion stream=… moving=true`).

## 4. Choosing the camera (`Switcher`), and the window

- Every 150 ms (the window timer) the app reads what the worker found and asks the
  `Switcher`. It stays on the camera on show while it moves; once it stops, it waits the
  **hold** (counted from its last motion, if it moved since coming on show), and it always
  stays the **least time** after a switch. Then it goes to the moving camera that has been
  moving longest (the rail's order breaks ties). Nothing moving: it stays.
- Clicking a camera in the rail while in Motion picks it by hand (the view stays Motion); it
  stays at least the least time. Opening the Motion view on a camera that isn't watched
  jumps to the first watched one.
- **On screen:** a large picture without the cards, a badge ("Motion now" in amber with an
  amber frame, otherwise "Last motion 12 s ago" or "No motion yet"), a **MOTION** tag on the
  rail rows that move, and "Watching N cameras" with **Edit** in the toolbar. With nothing
  ticked it explains how to tick cameras.

## 5. Full screen

- `MainWindow.fullscreen` drives Slint's `Window.full-screen`. The normal layout is hidden
  and `FullscreenLayer` (in `app.slint`) draws the picture, or the grid's tiles, on black.
  The sizes the worker scales to follow (`grid` helper: the whole window when full screen,
  tiles 4 px apart and centred).
- Entered with the small button on the picture (Single, Motion) or at the end of the grid's
  toolbar. Escape, F11, a double click or the button in the top bar leave it; switching to the
  Discord tab leaves it too.
- The top bar (name and state, or "Cameras 1–9 of 14") and the pointer hide after 3 s
  without the mouse moving. Clicks on grid tiles do nothing in full screen.

## 6. Checked, and not

- Unit tests: the detector (still, moving, noise, whole-picture brightening, sensitivity,
  size changes) and the switcher (start, hold, minimum, staying when nothing moves, order,
  picking by hand); `same_camera` and the config defaults; the form round trip.
- Run on Linux (Xvfb, software renderer) against mediamtx with three ffmpeg test streams,
  two of which show a moving square for 6 s every 40 s: the view switched between them as
  expected, the badge and rail tags followed, and saving a new sensitivity did not rebuild
  the camera. Full screen entered and left with the button, Escape and a double click (Xvfb
  has no window manager, so the window kept its size there).
- **Not checked:** Windows and macOS (full screen with a real window manager, the hidden
  pointer), real cameras (noise at night, rain, trees: the sensitivity range is a first
  guess), and CPU use with many watched full-size streams on OpenH264.
