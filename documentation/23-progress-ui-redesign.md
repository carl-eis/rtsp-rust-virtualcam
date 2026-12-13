# 23 — Progress: main window redesign, grid view and app icon

Date: 2026-12-13. Implements the approved design mockup: a new look for the main window, a
grid of live cameras, and the new icon embedded in the Windows exe. Built and run on Linux
against local test streams; §5 lists what still needs a person.

## 1. What the window looks like now

- **Look** (`crates/rtspcam-app/ui/theme.slint`, global `Ui`): graphite `#0b0d10` with an amber
  accent `#ffb224`, Inter for text and JetBrains Mono for addresses and figures. Both fonts are
  embedded with Slint's `import "….ttf"` (Inter is the engine's overlay font, JetBrains Mono is
  new in `assets/fonts/`, OFL), so no OS font is needed. `Ui` also has a light set of the same
  colours; `MainWindow` copies its `dark` property into `Ui.dark`, so the existing theme
  setting (system, light, dark) keeps working. The small controls (`ToolButton`, `Segment`,
  `Chip`, `Dot`, `Card`) are in the same file; icons are one-colour SVGs in `ui/icons/`,
  tinted with `colorize`.
- **Header:** logo, a Cameras/Discord switch (it replaces the `TabWidget`), "N of M cameras
  live", and icon buttons for light/dark mode, Settings and a **...** menu.
- **Camera rail** (left, 280 px): every stream with a status light, its address and a tag
  (`LIVE`, `IDLE`, `OFF`, `ERROR`, and `CONNECTING`, `STARTING`, `PAUSED` for the states in
  between; `cam_state` in `src/ui/app.rs`). **Find** and **Add** are at its top. A click opens
  the camera in the single view; a double click edits it, as a double click in the old table did.
- **Single view:** the name with **Edit**, **Stop**/**Start** and **Remove** beside it, the
  picture (16:9 unless the window is too low), and three cards: Virtual camera, Source and
  Latency. The cards hold what the text block held before; the latency figures come from the
  new `LatencyReport::figures()` (`rtspcam-engine/src/status.rs`), which changes as often as
  the report's lines do.
- **Grid view:** 4 (2×2), 9 (3×3), 12 (4×3) or 16 (4×4) cameras a page, numbered pages, and a
  click on a tile opens that camera in the single view. Tiles are as large as fits, 16:9.
- **Status bar:** virtual cameras active, problems by name, version.
- The tab, the view and the page size are remembered in `config.json`'s settings as
  `window_tab`, `window_view` and `grid_per_page` (extra fields, saved on quit when changed).

## 2. Decisions beyond the mockup

- **No menu bar.** The mockup has none, so its items moved: Find and Settings were already
  buttons; Import, Export, Open logs folder, About and Quit are in the header's **...** menu
  (a `ContextMenuArea`, so a right click there opens it too).
- **Dialogs and the Discord tab keep Slint's standard (Fluent) widgets.** They follow the same
  light/dark setting, but they are not restyled.
- **The window is larger:** minimum 940×560 (was 800×520), preferred 1280×800.
- **States the mockup doesn't have** got tags of their own instead of being forced into the
  four (see above). An empty list shows "No cameras yet" with the two buttons.
- **The light theme** was not in the mockup; its colours are derived from the dark ones.
- **Dashed frames** for the last page's empty places are solid: Slint can't draw dashes.

## 3. Pictures for many cameras

`src/ui/preview.rs` was one worker thread for one stream. It is still one thread, now for a
list of streams:

- `PreviewFeed::show(ids, open)` replaces the list. Streams that stay keep their `Preview`
  (an on-demand stream doesn't reconnect when the page or the view changes); the rest are
  dropped, which releases them. In the single view the list is the selected stream, in the
  grid the enabled streams of the open page, and nothing while the window is hidden,
  minimized or on the Discord tab (new: the Discord tab used to keep the preview open).
- **On-demand cameras on the open grid page connect** while the grid shows, as the design
  said; with 16 a page that is up to 16 connections.
- The worker scales every picture to the size it is shown at (one tile, or the single
  picture) and delivers a batch to the UI thread, at most one batch in flight. One stream is
  looked at every 33 ms as before; several every 80 ms (about 12 pictures a second each).
- **Smaller decoding:** `Preview::latest_for` already tells the pipeline how large the picture
  is needed, so with tile-sized requests the decoder may produce smaller pictures when no app
  needs larger ones. That only happens where the decoder can shrink (hardware decoding on
  Windows); with OpenH264 the tiles are scaled down from full-size pictures. The tile shows the
  decoded size.
- **Not measured:** CPU use of a full grid. The run in §4 was a debug build with the software
  renderer, which says nothing about a release build on Windows.

## 4. The icon

- `assets/icon.svg` is the drawing (also the header's logo); `tools/icon/make-icon.py` draws
  `icon.png` (256 px: window, tray, Linux packages) and `icon.ico` (16 to 256 px).
- **In the exe:** `crates/rtspcam-app/build.rs` passes `icon.ico` to `winresource`, next to the
  version information it already embedded. Until now the exe had no icon, so Explorer, the
  taskbar and the installer's shortcuts showed a blank one.
- **CI:** `tools/ci/check-icon.ps1` fails unless `rtspcam.exe` has the icon group resource. It
  runs in `ci.yml` after the release build, and in `tools/installer/build.ps1`, so the release
  workflow can't package an exe without it. The installer itself uses the icon too
  (`SetupIconFile`).

## 5. Verification

- Linux (Xvfb, software renderer), 14 streams from a local mediamtx with three ffmpeg test
  patterns: single view, grid at 9 and 16 a page, page 2 with empty places, the page-size
  list, opening a tile, the **...** menu, light mode, the Discord tab and the Settings dialog
  were looked at in screenshots, driven with real clicks.
- Unit tests: rail tags, grid paging, the status bar's problems line, the latency card, and
  `LatencyReport::figures()`.

### Not verified (needs a person)

- Windows and macOS: the look with the default (femtovg) renderer and at other display scales.
- The exe's icon in Explorer and the taskbar, and the installer's icon (CI only checks that the
  resource is there).
- CPU use of a full grid of real cameras, with and without hardware decoding.
- Keyboard use and screen readers with the new custom controls (they have roles, labels and
  Space/Enter handling, but nobody has tried them).
