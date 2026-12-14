//! The main window: the camera rail, one camera, a grid of them or the Motion view (one
//! camera, switching to the one that moves), the status bar, and the tray icon.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

use rtspcam_core::config::{ConfigStore, StreamConfig};
use rtspcam_core::constants::APP_DISPLAY_NAME;
use rtspcam_core::{Config, Theme, paths};
use rtspcam_engine::{
    Activity, CameraManager, CameraStatus, LatencyFigures, LatencyReport, VcamState,
    frame_rate_note, output_summary,
};
use rtspcam_pipeline::StreamState;
use rtspcam_platform::{Autostart, InstanceLock};
use slint::winit_030::WinitWindowAccessor as _;
use slint::{
    CloseRequestResponse, ComponentHandle as _, Image, Model as _, ModelRc, Timer, TimerMode,
    VecModel,
};
use uuid::Uuid;

use super::controls::{self, Controls};
use super::core::Core;
use super::generated::{
    AppTray, CamState, CameraItem, MainWindow, Stat, Theme as UiTheme, TileItem,
};
use super::motion::{Switcher, last_motion_text};
use super::preview::{Picture, PreviewFeed, Wanted};
use super::{
    controls_dialog, discover_dialog, files, message, picture_dialog, settings_dialog,
    stream_dialog,
};

/// How the window starts.
pub(crate) struct RunOptions {
    pub(crate) store: ConfigStore,
    pub(crate) config: Config,
    pub(crate) manager: CameraManager,
    pub(crate) instance: Box<dyn InstanceLock>,
    pub(crate) autostart: Box<dyn Autostart>,
    /// Whether this OS can make virtual cameras (otherwise the streams only preview).
    pub(crate) cameras_supported: bool,
    /// `--minimized`: start in the tray (or minimized, if "Minimize to tray" is off).
    pub(crate) start_minimized: bool,
    /// The Discord bot and `discord.json` (`None` if the settings folder is unknown).
    #[cfg(feature = "discord")]
    pub(crate) discord: Option<crate::discord::Discord>,
}

/// Where the window's layout is remembered (in `config.json`'s settings, as extra fields).
const TAB_KEY: &str = "window_tab";
const VIEW_KEY: &str = "window_view";
const PER_PAGE_KEY: &str = "grid_per_page";

/// How many cameras a page of the grid can show.
const PAGE_SIZES: [i32; 4] = [4, 9, 12, 16];
const DEFAULT_PAGE_SIZE: i32 = 9;

/// The views of the Cameras tab.
const SINGLE: i32 = 0;
const GRID: i32 = 1;
pub(crate) const MOTION: i32 = 2;

/// What the window remembers between runs: the tab (0: Cameras, 1: Discord), the view
/// ([`SINGLE`], [`GRID`] or [`MOTION`]) and the grid's page size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Layout {
    tab: i32,
    view: i32,
    per_page: i32,
}

/// Where the answer to a message or question goes.
pub(crate) type Reply = Box<dyn FnOnce(bool)>;

pub(crate) struct App {
    ui: slint::Weak<MainWindow>,
    pub(crate) core: Core,
    pub(crate) autostart: Box<dyn Autostart>,
    cameras_supported: bool,
    /// The rail's rows, and the stream id of each.
    cameras: Rc<VecModel<CameraItem>>,
    row_ids: RefCell<Vec<Uuid>>,
    /// The grid's open page: its tiles, the picture and the stream id of each.
    tiles: Rc<VecModel<TileItem>>,
    tile_images: Rc<VecModel<Image>>,
    tile_ids: RefCell<Vec<Uuid>>,
    preview: PreviewFeed,
    /// The streams whose picture is showing.
    pictures: RefCell<HashSet<Uuid>>,
    /// Which camera the Motion view shows.
    switcher: RefCell<Switcher>,
    /// The view the window showed last, to notice the Motion view opening.
    shown_view: Cell<i32>,
    tray: RefCell<Option<AppTray>>,
    told_about_discord: Cell<bool>,
    timers: RefCell<Vec<Timer>>,
    /// The selected stream's latency lines (rebuilt every couple of seconds).
    latency: RefCell<LatencyReport>,
    /// Where the open message sheet's answer goes.
    pub(crate) message_reply: RefCell<Option<Reply>>,
    pub(crate) stream_dialog: RefCell<Option<stream_dialog::State>>,
    pub(crate) discover_dialog: RefCell<Option<discover_dialog::State>>,
    pub(crate) picture_dialog: RefCell<Option<picture_dialog::State>>,
    pub(crate) controls_dialog: RefCell<Option<controls_dialog::State>>,
    /// The sound and the pan/tilt of the camera on show.
    pub(crate) controls: Controls,
    /// The ids of the output devices in the Settings dialog's list (the first, empty, is the
    /// system's default).
    pub(crate) sound_outputs: RefCell<Vec<String>>,
    /// Bumped by each "Test connection", so a late answer for an earlier test is ignored.
    pub(crate) test_generation: Arc<AtomicU64>,
    #[cfg(feature = "discord")]
    pub(crate) discord: Option<super::discord_tab::DiscordUi>,
    pub(crate) logs: super::logs_tab::Logs,
}

thread_local! {
    /// The running app, for results that arrive from other threads through the event loop.
    static CURRENT: RefCell<Weak<App>> = const { RefCell::new(Weak::new()) };
}

/// Runs `f` with the app, if it is still running. Call it on the UI thread (for example in a
/// closure passed to `slint::invoke_from_event_loop`).
pub(crate) fn with_app(f: impl FnOnce(&Rc<App>)) {
    let app = CURRENT.with(|c| c.borrow().upgrade());
    if let Some(app) = app {
        f(&app);
    }
}

/// Runs the window until the user quits, then shuts the cameras down.
pub(crate) fn run(options: RunOptions) -> anyhow::Result<()> {
    let RunOptions {
        store,
        config,
        manager,
        mut instance,
        autostart,
        cameras_supported,
        start_minimized,
        #[cfg(feature = "discord")]
        discord,
    } = options;

    let ui = MainWindow::new()?;
    let cameras = Rc::new(VecModel::default());
    ui.set_cameras(ModelRc::from(cameras.clone()));
    let tiles = Rc::new(VecModel::default());
    ui.set_tiles(ModelRc::from(tiles.clone()));
    let tile_images = Rc::new(VecModel::default());
    ui.set_tile_images(ModelRc::from(tile_images.clone()));
    let layout = saved_layout(&config);
    ui.set_tab(layout.tab);
    ui.set_view(layout.view);
    ui.set_per_page(layout.per_page);
    ui.set_version(format!("v{}", env!("CARGO_PKG_VERSION")).into());

    let start_muted = config.settings.sound.start_muted;
    let app = Rc::new(App {
        ui: ui.as_weak(),
        core: Core::new(store, config, manager),
        autostart,
        cameras_supported,
        cameras,
        row_ids: RefCell::default(),
        tiles,
        tile_images,
        tile_ids: RefCell::default(),
        preview: PreviewFeed::start(|pictures| with_app(|app| app.show_pictures(pictures))),
        pictures: RefCell::default(),
        switcher: RefCell::default(),
        shown_view: Cell::new(layout.view),
        tray: RefCell::new(None),
        told_about_discord: Cell::new(false),
        latency: RefCell::default(),
        timers: RefCell::default(),
        message_reply: RefCell::default(),
        stream_dialog: RefCell::default(),
        discover_dialog: RefCell::default(),
        picture_dialog: RefCell::default(),
        controls_dialog: RefCell::default(),
        controls: Controls::new(start_muted),
        sound_outputs: RefCell::default(),
        test_generation: Arc::default(),
        #[cfg(feature = "discord")]
        discord: discord.map(super::discord_tab::DiscordUi::new),
        logs: super::logs_tab::Logs::new(),
    });
    CURRENT.with(|c| *c.borrow_mut() = Rc::downgrade(&app));

    app.connect(&ui);
    message::connect(&app);
    stream_dialog::connect(&app);
    discover_dialog::connect(&app);
    picture_dialog::connect(&app);
    controls_dialog::connect(&app);
    controls::connect(&app);
    settings_dialog::connect(&app);
    super::logs_tab::connect(&app);
    #[cfg(feature = "discord")]
    {
        super::discord_tab::connect(&app);
        super::discord_tab::init(&app, &ui);
    }
    app.add_tray();

    // A second launch asks this copy to come forward.
    let weak = ui.as_weak();
    instance.on_show(Box::new(move || {
        let weak = weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                show_window(&ui);
            }
        });
    }));

    // Logout and shutdown (SIGTERM on Linux) quit like the tray's Quit, so the cameras are
    // removed instead of left behind.
    if let Some(runtime) = app.core.runtime() {
        runtime.spawn(async {
            crate::termination_requested().await;
            tracing::info!("the system asked the app to quit");
            let _ = slint::invoke_from_event_loop(|| with_app(|app| app.quit()));
        });
    }

    app.refresh_list();
    app.start_timers();

    if start_minimized && app.core.config.borrow().settings.minimize_to_tray {
        // Only the tray icon.
    } else {
        ui.show()?;
        if start_minimized {
            ui.window().set_minimized(true);
        }
    }

    // Hidden in the tray the window isn't visible, so run until Quit, not until no window.
    slint::run_event_loop_until_quit()?;

    // The window is gone: take the tray icon away, then shut down in order: the Discord bot
    // (leave the channel, close the connection), then the cameras.
    let _ = ui.hide();
    app.timers.borrow_mut().clear();
    app.tray.borrow_mut().take();
    app.preview.show(&[], |_| None);
    app.controls.shutdown();
    let now = Layout {
        tab: ui.get_tab(),
        view: ui.get_view(),
        per_page: ui.get_per_page(),
    };
    if now != layout {
        app.remember_layout(now);
    }
    #[cfg(feature = "discord")]
    if let Some(discord) = &app.discord {
        discord.bot.shutdown(super::core::SHUTDOWN_LIMIT);
    }
    app.core.shutdown();
    drop(instance);
    Ok(())
}

/// The layout the window had when the app last quit.
fn saved_layout(config: &Config) -> Layout {
    let saved = |key: &str| {
        config
            .settings
            .extra
            .get(key)
            .and_then(serde_json::Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
    };
    Layout {
        tab: saved(TAB_KEY).filter(|t| (0..=1).contains(t)).unwrap_or(0),
        view: saved(VIEW_KEY)
            .filter(|v| (SINGLE..=MOTION).contains(v))
            .unwrap_or(SINGLE),
        per_page: saved(PER_PAGE_KEY)
            .filter(|n| PAGE_SIZES.contains(n))
            .unwrap_or(DEFAULT_PAGE_SIZE),
    }
}

/// Brings the window back from the tray or the taskbar, in front.
fn show_window(ui: &MainWindow) {
    let _ = ui.show();
    let window = ui.window();
    window.set_minimized(false);
    window.with_winit_window(|w| w.focus_window());
}

/// Whether the OS is in dark mode; `None` before the window first opens, or when the OS
/// doesn't say.
fn os_dark(ui: &MainWindow) -> Option<bool> {
    ui.window()
        .with_winit_window(|w| w.theme())
        .flatten()
        .map(|theme| theme == slint::winit_030::winit::window::Theme::Dark)
}

impl App {
    pub(crate) fn ui(&self) -> Option<MainWindow> {
        self.ui.upgrade()
    }

    fn connect(self: &Rc<Self>, ui: &MainWindow) {
        macro_rules! on {
            ($callback:ident, $method:ident) => {{
                let me = Rc::downgrade(self);
                ui.$callback(move || {
                    if let Some(app) = me.upgrade() {
                        app.$method();
                    }
                });
            }};
        }
        on!(on_add_stream, add_stream);
        on!(on_find_cameras, find_cameras);
        on!(on_import_streams, import_streams);
        on!(on_export_streams, export_streams);
        on!(on_edit_stream, edit_stream);
        on!(on_remove_stream, remove_stream);
        on!(on_toggle_stream, toggle_stream);
        on!(on_open_settings, open_settings);
        on!(on_toggle_theme, toggle_theme);
        on!(on_quit, quit);
        on!(on_open_logs, open_logs);
        on!(on_about, about);

        on!(on_camera_selected, on_selection);
        on!(on_layout_changed, layout_changed);

        // Close (X) quits, like the tray's Quit.
        let me = Rc::downgrade(self);
        ui.window().on_close_requested(move || {
            if let Some(app) = me.upgrade() {
                app.quit();
            }
            CloseRequestResponse::HideWindow
        });
    }

    fn add_tray(self: &Rc<Self>) {
        let tray = match AppTray::new() {
            Ok(tray) => tray,
            Err(e) => {
                tracing::warn!(error = %e, "no tray icon");
                return;
            }
        };
        tray.set_tip(self.tooltip().into());
        let me = Rc::downgrade(self);
        tray.on_open(move || {
            if let Some(ui) = me.upgrade().and_then(|app| app.ui()) {
                show_window(&ui);
            }
        });
        let me = Rc::downgrade(self);
        tray.on_toggle_pause(move || {
            if let Some(app) = me.upgrade() {
                app.toggle_pause();
            }
        });
        let me = Rc::downgrade(self);
        tray.on_toggle_discord_mute(move || {
            #[cfg(feature = "discord")]
            if let Some(app) = me.upgrade() {
                super::discord_tab::toggle_mute(&app);
            }
            #[cfg(not(feature = "discord"))]
            let _ = &me;
        });
        let me = Rc::downgrade(self);
        tray.on_quit(move || {
            if let Some(app) = me.upgrade() {
                app.quit();
            }
        });
        *self.tray.borrow_mut() = Some(tray);
    }

    fn start_timers(self: &Rc<Self>) {
        let mut timers = self.timers.borrow_mut();
        let status = Timer::default();
        let me = Rc::downgrade(self);
        status.start(TimerMode::Repeated, Duration::from_millis(500), move || {
            if let Some(app) = me.upgrade() {
                app.tick_status();
            }
        });
        timers.push(status);
        // Minimizing has no event of its own; check often so the taskbar button goes quickly.
        let window = Timer::default();
        let me = Rc::downgrade(self);
        window.start(TimerMode::Repeated, Duration::from_millis(150), move || {
            if let Some(app) = me.upgrade() {
                app.tick_window();
            }
        });
        timers.push(window);
    }

    fn tooltip(&self) -> String {
        let statuses = self.core.statuses();
        let in_use = statuses.iter().filter(|s| s.clients > 0).count();
        let n = statuses.len();
        let cameras = if n == 1 { "camera" } else { "cameras" };
        if in_use > 0 {
            format!("{APP_DISPLAY_NAME} - {n} {cameras} active, {in_use} in use")
        } else {
            format!("{APP_DISPLAY_NAME} - {n} {cameras} active")
        }
    }

    /// Shows "Discord: Mute"/"Unmute" in the tray menu while the bot is in a channel.
    #[cfg(feature = "discord")]
    pub(crate) fn update_tray_discord(&self) {
        if let (Some(tray), Some(discord)) = (self.tray.borrow().as_ref(), &self.discord) {
            tray.set_discord_in_voice(discord.in_voice());
            tray.set_discord_muted(discord.muted());
        }
    }

    /// Saves the window's layout, for the next start.
    fn remember_layout(self: &Rc<Self>, layout: Layout) {
        let mut config = self.core.config.borrow().clone();
        for (key, value) in [
            (TAB_KEY, layout.tab),
            (VIEW_KEY, layout.view),
            (PER_PAGE_KEY, layout.per_page),
        ] {
            config
                .settings
                .extra
                .insert(key.into(), serde_json::Value::from(value));
        }
        if let Err(e) = self.core.save(config) {
            tracing::warn!(error = %e, "could not remember the window's layout");
        }
    }

    fn quit(&self) {
        // The event loop ends; `run` then shuts everything down in order.
        if let Some(ui) = self.ui() {
            let _ = ui.hide();
        }
        let _ = slint::quit_event_loop();
    }

    fn toggle_pause(self: &Rc<Self>) {
        self.core.set_paused(!self.core.is_paused());
        self.tick_status();
    }

    // ----- the rail -----

    /// The camera whose picture is on show by itself (the Single and Motion views, full
    /// screen or not), while the window can be seen. The controls on the picture are its.
    pub(crate) fn shown_camera(&self) -> Option<Uuid> {
        let ui = self.ui()?;
        let window = ui.window();
        if !window.is_visible() || window.is_minimized() || ui.get_tab() != 0 {
            return None;
        }
        match ui.get_view() {
            GRID => None,
            MOTION if ui.get_motion_watched() == 0 => None,
            _ => self.selected_id(),
        }
    }

    fn selected_id(&self) -> Option<Uuid> {
        let row = usize::try_from(self.ui()?.get_selected()).ok()?;
        self.row_ids.borrow().get(row).copied()
    }

    fn selected_stream(&self) -> Option<StreamConfig> {
        let id = self.selected_id()?;
        self.core.config.borrow().stream(id).cloned()
    }

    fn select(&self, id: Uuid) {
        let Some(ui) = self.ui() else { return };
        if let Some(row) = self.row_ids.borrow().iter().position(|r| *r == id) {
            ui.set_selected(row as i32);
        }
    }

    /// Rebuilds the rail from the config, keeping the selection.
    pub(crate) fn refresh_list(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        let keep = self.selected_id();
        {
            let config = self.core.config.borrow();
            ui.set_theme(match config.settings.theme {
                Theme::System => UiTheme::System,
                Theme::Light => UiTheme::Light,
                Theme::Dark => UiTheme::Dark,
            });
            let statuses = self.core.statuses();
            let rows: Vec<CameraItem> = config
                .streams
                .iter()
                .map(|s| camera_item(s, statuses.iter().find(|st| st.id == s.id), false))
                .collect();
            self.cameras.set_vec(rows);
            *self.row_ids.borrow_mut() = config.streams.iter().map(|s| s.id).collect();
        }
        let ids = self.row_ids.borrow();
        let row = keep
            .and_then(|id| ids.iter().position(|r| *r == id))
            // Nothing was selected: show the first stream.
            .or_else(|| (!ids.is_empty()).then_some(0));
        drop(ids);
        ui.set_selected(row.map_or(-1, |r| r as i32));
        self.update_rows();
        self.on_selection();
    }

    /// Updates every row of the rail, the grid's page, the header and the status bar from the
    /// current statuses.
    fn update_rows(&self) {
        let Some(ui) = self.ui() else { return };
        let statuses = self.core.statuses();
        {
            let config = self.core.config.borrow();
            let motion = ui.get_view() == MOTION;
            let switcher = self.switcher.borrow();
            for (i, id) in self.row_ids.borrow().iter().enumerate() {
                let Some(s) = config.stream(*id) else {
                    continue;
                };
                let moving = motion && switcher.is_moving(*id);
                let item = camera_item(s, statuses.iter().find(|st| st.id == *id), moving);
                if self.cameras.row_data(i).as_ref() != Some(&item) {
                    self.cameras.set_row_data(i, item);
                }
            }
        }
        self.update_tiles(&statuses);

        let total = self.row_ids.borrow().len();
        let live = statuses
            .iter()
            .filter(|s| s.activity.is_streaming())
            .count();
        ui.set_any_live(live > 0);
        ui.set_live_text(
            match total {
                0 => "No cameras".to_owned(),
                1 => format!("{live} of 1 camera live"),
                n => format!("{live} of {n} cameras live"),
            }
            .into(),
        );

        let paused = if self.core.is_paused() {
            " (paused)"
        } else {
            ""
        };
        let cameras = if self.cameras_supported {
            let active = statuses
                .iter()
                .filter(|s| s.vcam == VcamState::Ready)
                .count();
            format!(
                "{active} virtual camera{} active{paused}",
                if active == 1 { "" } else { "s" }
            )
        } else {
            format!("{}{paused}", rtspcam_platform::UNSUPPORTED_MESSAGE)
        };
        let problems: Vec<&str> = statuses
            .iter()
            .filter(|s| s.has_problem())
            .map(|s| s.name.as_str())
            .collect();
        ui.set_status_cameras(cameras.into());
        ui.set_status_errors(problems_text(&problems).into());
    }

    fn on_selection(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        ui.set_has_selection(self.selected_id().is_some());
        // Opening a camera from the grid changes the view too.
        self.layout_changed();
    }

    // ----- the grid -----

    /// The tab, the view, the page or the page size changed: shows the right page and the
    /// pictures that go with it.
    fn layout_changed(self: &Rc<Self>) {
        if let Some(ui) = self.ui() {
            let view = ui.get_view();
            if view == MOTION && self.shown_view.get() != MOTION {
                self.open_motion();
            }
            self.shown_view.set(view);
            if ui.get_tab() != 0 {
                ui.set_fullscreen(false);
            }
        }
        self.update_rows();
        self.set_picture_size();
        self.sync_preview();
        self.update_preview_message();
        self.update_details();
        controls::sync(self);
    }

    /// Fills the grid's open page, keeping the pictures of the cameras that stay on it.
    fn update_tiles(&self, statuses: &[CameraStatus]) {
        let Some(ui) = self.ui() else { return };
        let ids = self.row_ids.borrow();
        let per_page = Some(ui.get_per_page())
            .filter(|n| PAGE_SIZES.contains(n))
            .unwrap_or(DEFAULT_PAGE_SIZE) as usize;
        let (page, pages) = page_of(ids.len(), per_page, ui.get_page());
        ui.set_page_count(pages as i32);
        ui.set_page(page as i32);
        let first = page * per_page;
        let shown = &ids[first.min(ids.len())..(first + per_page).min(ids.len())];
        ui.set_range_text(
            if shown.is_empty() {
                "0".to_owned()
            } else {
                format!("{}–{}", first + 1, first + shown.len())
            }
            .into(),
        );

        let items: Vec<TileItem> = shown
            .iter()
            .enumerate()
            .filter_map(|(i, id)| {
                let camera = self.cameras.row_data(first + i)?;
                let meta = match statuses
                    .iter()
                    .find(|st| st.id == *id)
                    .map(|st| &st.activity)
                {
                    Some(Activity::Running(StreamState::Streaming(stats))) => {
                        format!("{}×{}", stats.decoded_size.0, stats.decoded_size.1)
                    }
                    _ => camera.chip.to_string(),
                };
                Some(TileItem {
                    name: camera.name,
                    state: camera.state,
                    meta: meta.into(),
                    camera: (first + i) as i32,
                })
            })
            .collect();

        let mut tile_ids = self.tile_ids.borrow_mut();
        if *tile_ids == shown {
            for (i, item) in items.into_iter().enumerate() {
                if self.tiles.row_data(i).as_ref() != Some(&item) {
                    self.tiles.set_row_data(i, item);
                }
            }
            return;
        }
        let images: Vec<Image> = shown
            .iter()
            .map(|id| {
                tile_ids
                    .iter()
                    .position(|old| old == id)
                    .and_then(|i| self.tile_images.row_data(i))
                    .unwrap_or_default()
            })
            .collect();
        *tile_ids = shown.to_vec();
        self.tiles.set_vec(items);
        self.tile_images.set_vec(images);
    }

    // ----- pictures and details -----

    /// Shows the pictures of the selected stream, or of the grid's open page (which makes
    /// on-demand streams connect), while the cameras can be seen, and none otherwise.
    fn sync_preview(&self) {
        let Some(ui) = self.ui() else { return };
        let window = ui.window();
        let visible = window.is_visible() && !window.is_minimized() && ui.get_tab() == 0;
        let view = ui.get_view();
        let grid = view == GRID;
        let wanted: Vec<Wanted> = {
            let config = self.core.config.borrow();
            let enabled = |id: &Uuid| config.stream(*id).is_some_and(|s| s.enabled);
            let shown = |id: Uuid| Wanted {
                id,
                shown: true,
                watch: None,
            };
            let mut wanted: Vec<Wanted> = match (visible, view) {
                (false, _) => Vec::new(),
                (true, GRID) => self.tile_ids.borrow().iter().copied().map(shown).collect(),
                (true, _) => self.selected_id().into_iter().map(shown).collect(),
            };
            wanted.retain(|w| enabled(&w.id));
            if visible && view == MOTION {
                // Every watched camera, shown or not.
                for s in watched(&config) {
                    let watch = Some(s.motion.sensitivity);
                    match wanted.iter_mut().find(|w| w.id == s.id) {
                        Some(w) => w.watch = watch,
                        None => wanted.push(Wanted {
                            id: s.id,
                            shown: false,
                            watch,
                        }),
                    }
                }
            }
            wanted
        };
        // A camera may not exist yet (it was just enabled); the next tick tries again.
        if !self.preview.show(&wanted, |id| self.core.open_preview(id)) {
            return;
        }
        // The worker draws every picture again; until then keep the ones that stay.
        let mut pictures = self.pictures.borrow_mut();
        pictures.retain(|id| wanted.iter().any(|w| w.shown && w.id == *id));
        if grid || !self.selected_id().is_some_and(|id| pictures.contains(&id)) {
            ui.set_preview_image(Image::default());
        }
        for (i, id) in self.tile_ids.borrow().iter().enumerate() {
            if !(grid && pictures.contains(id)) {
                self.tile_images.set_row_data(i, Image::default());
            }
        }
    }

    /// Takes the pictures the preview worker made. Runs on the UI thread.
    fn show_pictures(&self, batch: Vec<Picture>) {
        let Some(ui) = self.ui() else { return };
        let grid = ui.get_view() == GRID;
        let selected = self.selected_id();
        for (id, picture) in batch {
            {
                let mut pictures = self.pictures.borrow_mut();
                if picture.is_some() {
                    pictures.insert(id);
                } else {
                    pictures.remove(&id);
                }
            }
            let image = picture.map(Image::from_rgba8).unwrap_or_default();
            if grid {
                if let Some(i) = self.tile_ids.borrow().iter().position(|t| *t == id) {
                    self.tile_images.set_row_data(i, image);
                }
            } else if selected == Some(id) {
                ui.set_preview_image(image);
            }
        }
        self.update_preview_message();
    }

    /// Tells the preview worker how large the pictures are shown, in physical pixels.
    fn set_picture_size(&self) {
        let Some(ui) = self.ui() else { return };
        let scale = ui.window().scale_factor();
        let (width, height) = match ui.get_view() {
            GRID => (ui.get_tile_width(), ui.get_tile_height()),
            MOTION => (ui.get_motion_width(), ui.get_motion_height()),
            _ => (ui.get_preview_width(), ui.get_preview_height()),
        };
        self.preview
            .set_target((width * scale) as u32, (height * scale) as u32);
    }

    /// What the selected stream is doing, over the place for its picture while it has none.
    fn update_preview_message(&self) {
        let Some(ui) = self.ui() else { return };
        let text = match self.selected_stream() {
            None => String::new(),
            Some(s) if self.pictures.borrow().contains(&s.id) => String::new(),
            Some(s) if !s.enabled => "Stopped. Press Start to stream.".to_owned(),
            Some(s) => self
                .core
                .status(s.id)
                .map_or_else(|| "Starting...".to_owned(), |st| st.activity.summary()),
        };
        ui.set_preview_message(text.into());
    }

    /// Fills in the selected stream's name, state and the three cards.
    fn update_details(&self) {
        let Some(ui) = self.ui() else { return };
        let Some(s) = self.selected_stream() else {
            return;
        };
        let status = self.core.status(s.id);
        let item = camera_item(&s, status.as_ref(), false);
        ui.set_selected_name(item.name);
        ui.set_selected_state(item.state);
        ui.set_selected_chip(item.chip);
        ui.set_selected_address(s.url().into());
        ui.set_toggle_text(if s.enabled { "Stop" } else { "Start" }.into());

        // Virtual camera.
        let (title, note) = match status.as_ref().map(|st| (&st.vcam, st.clients)) {
            None if !s.enabled => ("Stopped".to_owned(), String::new()),
            None | Some((VcamState::Pending, _)) => {
                ("Creating the camera...".to_owned(), String::new())
            }
            Some((VcamState::Ready, clients)) => (
                format!("“{}” is available to apps", s.name),
                match clients {
                    0 => String::new(),
                    1 => "In use by 1 app".to_owned(),
                    n => format!("In use by {n} apps"),
                },
            ),
            Some((VcamState::Unsupported(why), _)) => (
                "Not available on this computer".to_owned(),
                format!("{why}."),
            ),
            Some((VcamState::Failed(why), _)) => {
                ("The camera could not be created".to_owned(), why.clone())
            }
        };
        ui.set_vcam_title(title.into());
        ui.set_vcam_note(note.into());
        ui.set_vcam_detail(
            format!(
                "{} · {}",
                output_summary(&s.output, status.as_ref().map(|st| st.offered)),
                if s.on_demand {
                    "on demand"
                } else {
                    "always connected"
                }
            )
            .into(),
        );

        // Source.
        let activity = status.as_ref().map(|st| &st.activity);
        let streaming = match activity {
            Some(Activity::Running(StreamState::Streaming(stats))) => Some(stats),
            _ => None,
        };
        let (title, detail, note) = match (streaming, activity) {
            (Some(stats), _) => (
                format!(
                    "{} {}×{} · {:.1} fps · {:.1} Mbit/s",
                    stats.codec,
                    stats.width,
                    stats.height,
                    stats.fps,
                    stats.bitrate as f64 / 1e6
                ),
                stats.decoder.clone(),
                frame_rate_note(stats.fps, s.output.fps).unwrap_or_default(),
            ),
            (None, Some(activity)) => (
                activity.summary(),
                String::new(),
                activity.hint().unwrap_or_default(),
            ),
            (None, None) if s.enabled => ("Starting...".to_owned(), String::new(), String::new()),
            (None, None) => ("Not streaming".to_owned(), String::new(), String::new()),
        };
        ui.set_source_title(title.into());
        ui.set_source_detail(detail.into());
        ui.set_source_note(note.into());

        // Latency.
        let mut latency = self.latency.borrow_mut();
        latency.update(s.id, streaming, Instant::now());
        let (value, stats) = latency_stats(latency.figures());
        ui.set_latency_value(value.into());
        let stats: Vec<Stat> = stats
            .into_iter()
            .map(|(label, value)| Stat {
                label: label.into(),
                value: value.into(),
            })
            .collect();
        let shown = ui.get_latency_stats();
        if !shown.iter().eq(stats.iter().cloned()) {
            ui.set_latency_stats(ModelRc::new(VecModel::from(stats)));
        }
    }

    // ----- timers -----

    fn tick_status(self: &Rc<Self>) {
        // Edits made to config.json by hand.
        if let Some(config) = self.core.take_external_change() {
            *self.core.config.borrow_mut() = config;
            self.refresh_list();
        } else {
            self.update_rows();
            self.update_details();
        }
        if let Some(tray) = self.tray.borrow().as_ref() {
            tray.set_tip(self.tooltip().into());
            tray.set_paused(self.core.is_paused());
        }
        #[cfg(feature = "discord")]
        super::discord_tab::tick(self);
        // Do not hold streams open for a window nobody can see, and open the preview of a
        // camera that has just been created.
        self.sync_preview();
        self.update_preview_message();
    }

    fn tick_window(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        let window = ui.window();
        if window.is_visible()
            && window.is_minimized()
            && self.core.config.borrow().settings.minimize_to_tray
        {
            // Leaves the taskbar and the app switcher; the tray icon brings it back.
            let _ = ui.hide();
            self.sync_preview();
        }
        if let Some(dark) = os_dark(&ui) {
            ui.set_os_dark(dark);
        }
        self.tick_motion();
        controls::sync(self);
        super::logs_tab::sync(self);
        // The pictures are scaled to the size they are shown at, which follows the window.
        self.set_picture_size();
    }

    // ----- motion -----

    /// The Motion view opens: shows a watched camera, unless one is selected already.
    fn open_motion(&self) {
        let first = {
            let config = self.core.config.borrow();
            let selected = self.selected_id();
            let watched: Vec<Uuid> = watched(&config).map(|s| s.id).collect();
            match selected {
                Some(id) if watched.contains(&id) => None,
                _ => watched.first().copied(),
            }
        };
        if let Some(id) = first {
            self.select(id);
            if let Some(ui) = self.ui() {
                ui.set_has_selection(true);
            }
        }
    }

    /// Switches the Motion view to the camera that moves, and shows what it found.
    fn tick_motion(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        let now = Instant::now();
        let (watched, settings): (Vec<Uuid>, _) = {
            let config = self.core.config.borrow();
            (
                watched(&config).map(|s| s.id).collect(),
                config.settings.motion,
            )
        };
        ui.set_motion_watched(watched.len() as i32);
        if ui.get_view() != MOTION || ui.get_tab() != 0 {
            return;
        }
        let found = self.preview.motion();
        let moving: Vec<(Uuid, bool)> = watched
            .iter()
            .map(|id| (*id, found.get(id).copied().unwrap_or(false)))
            .collect();
        let selected = self.selected_id();
        let next = {
            let mut switcher = self.switcher.borrow_mut();
            // A camera picked in the rail.
            if let Some(id) = selected {
                switcher.show(id, now);
            }
            switcher.update(
                now,
                &moving,
                Duration::from_secs(settings.hold_seconds.into()),
                Duration::from_secs(settings.min_seconds.into()),
            )
        };
        if let Some(id) = next.filter(|id| Some(*id) != selected) {
            tracing::debug!(%id, "motion: switching camera");
            self.select(id);
            self.on_selection();
        }
        let switcher = self.switcher.borrow();
        let (active, text) = match self.selected_id() {
            Some(id) => (
                switcher.is_moving(id),
                last_motion_text(switcher.is_moving(id), switcher.last_motion(id), now),
            ),
            None => (false, String::new()),
        };
        ui.set_motion_active(active);
        if ui.get_motion_text() != text.as_str() {
            ui.set_motion_text(text.into());
        }
        // The rail's MOTION tags.
        drop(switcher);
        let switcher = self.switcher.borrow();
        for (i, id) in self.row_ids.borrow().iter().enumerate() {
            if let Some(mut item) = self.cameras.row_data(i) {
                let moving = switcher.is_moving(*id);
                if item.moving != moving {
                    item.moving = moving;
                    self.cameras.set_row_data(i, item);
                }
            }
        }
    }

    // ----- actions -----

    fn add_stream(self: &Rc<Self>) {
        let others = self.core.config.borrow().streams.clone();
        stream_dialog::open(
            self,
            StreamConfig::default(),
            stream_dialog::Mode::Add,
            others,
            Box::new(|app, stream| app.add_new(stream)),
        );
    }

    /// Scans for ONVIF cameras, then lets the user review the chosen one like any new stream.
    fn find_cameras(self: &Rc<Self>) {
        let others = self.core.config.borrow().streams.clone();
        discover_dialog::open(
            self,
            others,
            Box::new(|app, found| {
                let others = app.core.config.borrow().streams.clone();
                stream_dialog::open(
                    app,
                    found,
                    stream_dialog::Mode::Add,
                    others,
                    Box::new(|app, stream| app.add_new(stream)),
                );
            }),
        );
    }

    /// Adds the streams from a file chosen by the user.
    fn import_streams(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        let me = Rc::downgrade(self);
        let _ = slint::spawn_local(async move {
            let Some(path) = files::open_json(&ui).await else {
                return;
            };
            let Some(app) = me.upgrade() else { return };
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(e) => {
                    let text = format!("Could not read {}: {e}", path.display());
                    message::inform(&app, "Import streams", &text);
                    return;
                }
            };
            let mut config = app.core.config.borrow().clone();
            let report = match rtspcam_core::config::import_streams(&mut config, &text) {
                Ok(report) => report,
                Err(e) => {
                    message::inform(&app, "Import streams", &e.to_string());
                    return;
                }
            };
            if !report.added.is_empty() && !app.save(config) {
                return;
            }
            let summary = report.summary().replace("\r\n", "\n");
            message::inform(&app, "Import streams", &summary);
        });
    }

    /// Writes all streams, without passwords, to a file chosen by the user.
    fn export_streams(self: &Rc<Self>) {
        let streams = self.core.config.borrow().streams.clone();
        if streams.is_empty() {
            message::inform(self, "Export streams", "There are no streams to export.");
            return;
        }
        let Some(ui) = self.ui() else { return };
        let me = Rc::downgrade(self);
        let _ = slint::spawn_local(async move {
            let Some(path) = files::save_json(&ui, "rtspcam-streams.json").await else {
                return;
            };
            let Some(app) = me.upgrade() else { return };
            let result = rtspcam_core::config::export_streams(&streams)
                .map_err(|e| e.to_string())
                .and_then(|text| std::fs::write(&path, text).map_err(|e| e.to_string()));
            let text = match result {
                Ok(()) => format!(
                    "Exported {} stream{} to {}.\n\nPasswords are not included.",
                    streams.len(),
                    if streams.len() == 1 { "" } else { "s" },
                    path.display()
                ),
                Err(e) => format!("Could not write {}: {e}", path.display()),
            };
            message::inform(&app, "Export streams", &text);
        });
    }

    fn add_new(self: &Rc<Self>, stream: StreamConfig) {
        let mut config = self.core.config.borrow().clone();
        let id = stream.id;
        config.streams.push(stream);
        if self.save(config) {
            self.select(id);
            self.on_selection();
            if self.cameras_supported && !self.told_about_discord.replace(true) {
                message::inform(
                    self,
                    "Camera added",
                    "Restart Discord if the camera doesn't appear in Settings > Voice & Video.",
                );
            }
        }
    }

    fn edit_stream(self: &Rc<Self>) {
        let Some(existing) = self.selected_stream() else {
            return;
        };
        let others = self.core.config.borrow().streams.clone();
        stream_dialog::open(
            self,
            existing,
            stream_dialog::Mode::Edit,
            others,
            Box::new(|app, updated| {
                let mut config = app.core.config.borrow().clone();
                if let Some(slot) = config.stream_mut(updated.id) {
                    *slot = updated;
                    app.save(config);
                }
            }),
        );
    }

    fn remove_stream(self: &Rc<Self>) {
        let Some(stream) = self.selected_stream() else {
            return;
        };
        let me = Rc::downgrade(self);
        message::ask(
            self,
            "Remove stream",
            &format!(
                "Remove \"{}\"?\nThe camera disappears from every app that uses it.",
                stream.name
            ),
            move |yes| {
                let Some(app) = me.upgrade() else { return };
                if yes {
                    let mut config = app.core.config.borrow().clone();
                    config.streams.retain(|s| s.id != stream.id);
                    app.save(config);
                }
            },
        );
    }

    fn toggle_stream(self: &Rc<Self>) {
        let Some(stream) = self.selected_stream() else {
            return;
        };
        let mut config = self.core.config.borrow().clone();
        if let Some(s) = config.stream_mut(stream.id) {
            s.enabled = !s.enabled;
            self.save(config);
        }
    }

    fn open_settings(self: &Rc<Self>) {
        settings_dialog::open(self);
    }

    /// Switches between light and dark. Picking what the OS uses follows the OS again.
    fn toggle_theme(self: &Rc<Self>) {
        let Some(ui) = self.ui() else { return };
        let dark = !ui.get_dark();
        let mut config = self.core.config.borrow().clone();
        config.settings.theme = if os_dark(&ui) == Some(dark) {
            Theme::System
        } else if dark {
            Theme::Dark
        } else {
            Theme::Light
        };
        self.save(config);
    }

    /// Saves and applies a changed config; shows the error if saving failed.
    pub(crate) fn save(self: &Rc<Self>, config: Config) -> bool {
        match self.core.save(config) {
            Ok(()) => {
                self.refresh_list();
                true
            }
            Err(e) => {
                message::inform(
                    self,
                    APP_DISPLAY_NAME,
                    &format!("Could not save the settings: {e}"),
                );
                false
            }
        }
    }

    pub(crate) fn open_logs(self: &Rc<Self>) {
        let opened = paths::log_dir().map_err(|e| e.to_string()).and_then(|dir| {
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            rtspcam_platform::desktop::open_folder(&dir)
                .map_err(|e| format!("Could not open {}: {e}", dir.display()))
        });
        if let Err(e) = opened {
            message::inform(self, "Open logs folder", &e);
        }
    }

    fn about(self: &Rc<Self>) {
        message::inform(
            self,
            &format!("About {APP_DISPLAY_NAME}"),
            &format!(
                "{APP_DISPLAY_NAME} {}\n\nTurns RTSP streams into virtual webcams.",
                env!("CARGO_PKG_VERSION")
            ),
        );
    }
}

/// The streams the Motion view watches, in the rail's order.
fn watched(config: &Config) -> impl Iterator<Item = &StreamConfig> {
    config
        .streams
        .iter()
        .filter(|s| s.enabled && s.motion.watch)
}

/// A stream's row in the rail.
fn camera_item(stream: &StreamConfig, status: Option<&CameraStatus>, moving: bool) -> CameraItem {
    let (state, chip) = cam_state(stream.enabled, status);
    let url = stream.url();
    let host = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
    CameraItem {
        name: stream.name.as_str().into(),
        host: host.into(),
        state,
        chip: chip.into(),
        moving,
    }
}

/// The colour and the tag a stream gets in the rail and the grid.
fn cam_state(enabled: bool, status: Option<&CameraStatus>) -> (CamState, &'static str) {
    let Some(status) = status.filter(|_| enabled) else {
        return if enabled {
            (CamState::Idle, "STARTING")
        } else {
            (CamState::Off, "OFF")
        };
    };
    if status.has_problem() {
        return (CamState::Error, "ERROR");
    }
    match &status.activity {
        Activity::Paused => (CamState::Off, "PAUSED"),
        Activity::Idle | Activity::Running(StreamState::Idle) => (CamState::Idle, "IDLE"),
        Activity::Running(StreamState::Connecting { .. }) => (CamState::Idle, "CONNECTING"),
        Activity::Running(StreamState::Streaming(_)) => (CamState::Live, "LIVE"),
        // Both count as problems, so they were handled above.
        Activity::Invalid(_) | Activity::Running(StreamState::Retrying { .. }) => {
            (CamState::Error, "ERROR")
        }
    }
}

/// The grid page to show and the number of pages, for `count` cameras at `per_page` a page
/// when page `wanted` was asked for. There is always one page, even if it is empty.
fn page_of(count: usize, per_page: usize, wanted: i32) -> (usize, usize) {
    let pages = count.div_ceil(per_page.max(1)).max(1);
    let page = usize::try_from(wanted).unwrap_or(0).min(pages - 1);
    (page, pages)
}

/// The status bar's line about the streams that have a problem.
fn problems_text(names: &[&str]) -> String {
    match names {
        [] => "No problems".to_owned(),
        [name] => format!("1 problem: {name}"),
        _ => format!("{} problems: {}", names.len(), names.join(", ")),
    }
}

/// The latency card: the headline figure, and the smaller ones with their labels.
fn latency_stats(figures: Option<&LatencyFigures>) -> (String, Vec<(String, String)>) {
    let Some(f) = figures else {
        return ("—".to_owned(), Vec::new());
    };
    (
        format!("{} ms", f.latency.as_millis()),
        vec![
            (
                "Behind live".to_owned(),
                format!("{} ms {}", f.drift.as_millis(), f.trend),
            ),
            (
                "Decoder".to_owned(),
                format!("{:.1} ms", f.decode_time.as_secs_f64() * 1000.0),
            ),
            (
                format!("Skipped ({} ms)", f.cap.as_millis()),
                f.frames_skipped.to_string(),
            ),
            ("Resyncs".to_owned(), f.resyncs.to_string()),
        ],
    )
}

#[cfg(test)]
mod tests {
    use rtspcam_pipeline::{StreamStats, VideoCodec};

    use super::*;

    fn status(activity: Activity, vcam: VcamState) -> CameraStatus {
        CameraStatus {
            id: Uuid::new_v4(),
            name: "Porch".to_owned(),
            activity,
            vcam,
            clients: 0,
            previews: 0,
            offered: (1280, 720, 30),
        }
    }

    fn streaming() -> Activity {
        Activity::Running(StreamState::Streaming(StreamStats {
            codec: VideoCodec::H264,
            decoder: String::new(),
            width: 1280,
            height: 720,
            decoded_size: (640, 360),
            fps: 30.0,
            bitrate: 0,
            latency: Duration::ZERO,
            decode_time: Duration::ZERO,
            drift: Duration::ZERO,
            frames_decoded: 0,
            decode_errors: 0,
            packets_lost: 0,
            frames_skipped: 0,
            resyncs: 0,
        }))
    }

    #[test]
    fn rail_tags() {
        let tag = |enabled, status: Option<CameraStatus>| cam_state(enabled, status.as_ref());
        assert_eq!(tag(false, None), (CamState::Off, "OFF"));
        // A stopped stream is off whatever its camera last reported.
        assert_eq!(
            tag(false, Some(status(streaming(), VcamState::Ready))),
            (CamState::Off, "OFF")
        );
        assert_eq!(tag(true, None), (CamState::Idle, "STARTING"));
        assert_eq!(
            tag(true, Some(status(Activity::Idle, VcamState::Ready))),
            (CamState::Idle, "IDLE")
        );
        assert_eq!(
            tag(true, Some(status(Activity::Paused, VcamState::Ready))),
            (CamState::Off, "PAUSED")
        );
        assert_eq!(
            tag(true, Some(status(streaming(), VcamState::Ready))),
            (CamState::Live, "LIVE")
        );
        assert_eq!(
            tag(
                true,
                Some(status(
                    Activity::Running(StreamState::Connecting { attempt: 1 }),
                    VcamState::Pending
                ))
            ),
            (CamState::Idle, "CONNECTING")
        );
        assert_eq!(
            tag(
                true,
                Some(status(
                    Activity::Invalid("no such protocol".to_owned()),
                    VcamState::Ready
                ))
            ),
            (CamState::Error, "ERROR")
        );
        // The stream is fine but its virtual camera isn't.
        assert_eq!(
            tag(
                true,
                Some(status(streaming(), VcamState::Failed("denied".to_owned())))
            ),
            (CamState::Error, "ERROR")
        );
    }

    #[test]
    fn grid_pages() {
        assert_eq!(page_of(0, 9, 0), (0, 1));
        assert_eq!(page_of(9, 9, 0), (0, 1));
        assert_eq!(page_of(14, 9, 1), (1, 2));
        assert_eq!(page_of(14, 4, 3), (3, 4));
        // A page that no longer exists (cameras were removed, or the pages got larger).
        assert_eq!(page_of(14, 16, 3), (0, 1));
        assert_eq!(page_of(14, 9, -1), (0, 2));
    }

    #[test]
    fn status_bar_problems() {
        assert_eq!(problems_text(&[]), "No problems");
        assert_eq!(problems_text(&["Loft"]), "1 problem: Loft");
        assert_eq!(problems_text(&["Loft", "Porch"]), "2 problems: Loft, Porch");
    }

    #[test]
    fn latency_card() {
        assert_eq!(latency_stats(None), ("—".to_owned(), Vec::new()));
        let figures = LatencyFigures {
            latency: Duration::from_millis(8),
            decode_time: Duration::from_micros(8300),
            drift: Duration::from_millis(9),
            trend: "steady",
            cap: Duration::from_millis(350),
            frames_skipped: 61,
            resyncs: 0,
        };
        let (value, stats) = latency_stats(Some(&figures));
        assert_eq!(value, "8 ms");
        let stats: Vec<(&str, &str)> = stats
            .iter()
            .map(|(label, value)| (label.as_str(), value.as_str()))
            .collect();
        assert_eq!(
            stats,
            [
                ("Behind live", "9 ms steady"),
                ("Decoder", "8.3 ms"),
                ("Skipped (350 ms)", "61"),
                ("Resyncs", "0"),
            ]
        );
    }
}
