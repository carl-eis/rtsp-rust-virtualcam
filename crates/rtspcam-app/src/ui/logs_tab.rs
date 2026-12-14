//! The Logs tab: shows the lines `rtspcam_core::logging` keeps in memory and copies them.

use std::cell::Cell;
use std::rc::Rc;

use rtspcam_core::logging::{self, LineLevel, RECENT_LINES};
use slint::{ComponentHandle as _, Model as _, ModelRc, VecModel};

use super::app::App;
use super::generated::{LogRow, LogsTab};

/// The Logs tab's number in the window's `tab` property.
pub(crate) const TAB: i32 = 2;

/// How long "Copied 120 lines" stays.
const NOTE_TICKS: u32 = 20;

pub(crate) struct Logs {
    rows: Rc<VecModel<LogRow>>,
    /// The number of the next line to fetch.
    next: Cell<u64>,
    /// Lines below this number were cleared from the page (they stay in the log file).
    cleared_before: Cell<u64>,
    note_ticks: Cell<u32>,
}

impl Logs {
    pub(crate) fn new() -> Self {
        Self {
            rows: Rc::new(VecModel::default()),
            next: Cell::new(0),
            cleared_before: Cell::new(0),
            note_ticks: Cell::new(0),
        }
    }
}

fn level_number(level: LineLevel) -> i32 {
    match level {
        LineLevel::Error => 0,
        LineLevel::Warn => 1,
        LineLevel::Info => 2,
        LineLevel::Debug => 3,
    }
}

pub(crate) fn connect(app: &Rc<App>) {
    let Some(ui) = app.ui() else { return };
    let tab = ui.global::<LogsTab>();
    tab.set_lines(ModelRc::from(app.logs.rows.clone()));

    let weak = Rc::downgrade(app);
    tab.on_prepare_copy(move || {
        let Some(app) = weak.upgrade() else { return };
        let Some(ui) = app.ui() else { return };
        let (lines, _) = logging::recent(app.logs.cleared_before.get());
        let text = lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let tab = ui.global::<LogsTab>();
        tab.set_note(copied_note(lines.len()).into());
        tab.set_all_text(text.into());
        app.logs.note_ticks.set(NOTE_TICKS);
    });

    let weak = Rc::downgrade(app);
    tab.on_copied(move || {
        // The text is on the clipboard: don't keep a second copy of it in the window.
        if let Some(ui) = weak.upgrade().and_then(|app| app.ui()) {
            ui.global::<LogsTab>().set_all_text("".into());
        }
    });

    let weak = Rc::downgrade(app);
    tab.on_clear(move || {
        let Some(app) = weak.upgrade() else { return };
        let (_, next) = logging::recent(u64::MAX);
        app.logs.cleared_before.set(next);
        app.logs.next.set(next);
        app.logs.rows.set_vec(Vec::new());
    });

    let weak = Rc::downgrade(app);
    tab.on_open_folder(move || {
        if let Some(app) = weak.upgrade() {
            app.open_logs();
        }
    });
}

fn copied_note(lines: usize) -> String {
    match lines {
        0 => "Nothing to copy yet".to_owned(),
        1 => "Copied 1 line".to_owned(),
        n => format!("Copied {n} lines"),
    }
}

/// Adds what was logged since the last call. Only does work while the tab is open.
pub(crate) fn sync(app: &Rc<App>) {
    let Some(ui) = app.ui() else { return };
    if ui.get_tab() != TAB {
        return;
    }
    let logs = &app.logs;
    let tab = ui.global::<LogsTab>();
    if logs.note_ticks.get() > 0 {
        logs.note_ticks.set(logs.note_ticks.get() - 1);
        if logs.note_ticks.get() == 0 {
            tab.set_note("".into());
        }
    }
    let (lines, next) = logging::recent(logs.next.get().max(logs.cleared_before.get()));
    logs.next.set(next);
    if lines.is_empty() {
        return;
    }
    for line in lines {
        logs.rows.push(LogRow {
            text: line.text.into(),
            level: level_number(line.level),
        });
    }
    let extra = logs.rows.row_count().saturating_sub(RECENT_LINES);
    for _ in 0..extra {
        logs.rows.remove(0);
    }
    tab.set_added(tab.get_added().wrapping_add(1));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_note_counts_lines() {
        assert_eq!(copied_note(0), "Nothing to copy yet");
        assert_eq!(copied_note(1), "Copied 1 line");
        assert_eq!(copied_note(120), "Copied 120 lines");
    }
}
