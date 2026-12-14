//! `tracing` setup: daily rolling log files, optional stderr output, a runtime-adjustable
//! level, a panic hook that logs panics before the default handler runs, and the latest lines
//! kept in memory for the app's Logs page ([`recent`]).

use std::backtrace::Backtrace;
use std::collections::VecDeque;
use std::fmt;
use std::panic::{self, PanicHookInfo};
use std::path::PathBuf;
use std::sync::Mutex;

use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{self, Rotation};
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;
use tracing_subscriber::{EnvFilter, Registry, fmt as tfmt, reload};

use crate::config::LogLevel;

/// Environment variable that overrides the configured level, using `EnvFilter` syntax
/// (for example `RTSPCAM_LOG=debug,retina=trace`).
pub const LOG_ENV_VAR: &str = "RTSPCAM_LOG";

#[derive(Debug, Clone)]
pub struct LogOptions {
    /// Folder for the log files, usually [`paths::log_dir`](crate::paths::log_dir).
    pub dir: PathBuf,
    /// File name prefix, for example `"rtspcam"` gives `rtspcam.2026-10-08.log`.
    pub file_prefix: String,
    pub level: LogLevel,
    /// Also write to stderr (for the CLI and debug builds).
    pub stderr: bool,
    /// Number of daily files to keep.
    pub max_files: usize,
}

impl LogOptions {
    pub fn new(dir: impl Into<PathBuf>, file_prefix: impl Into<String>) -> Self {
        Self {
            dir: dir.into(),
            file_prefix: file_prefix.into(),
            level: LogLevel::Info,
            stderr: false,
            max_files: 7,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LoggingError {
    #[error("could not create the log folder {dir}: {source}")]
    CreateDir {
        dir: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("could not create the log file in {dir}: {source}")]
    Appender {
        dir: PathBuf,
        #[source]
        source: rolling::InitError,
    },
    #[error("a global tracing subscriber is already installed")]
    AlreadyInitialized(#[from] tracing_subscriber::util::TryInitError),
}

/// Keeps the background log writer alive. Dropping it flushes buffered lines, so keep it in
/// `main` until the process exits.
pub struct LogGuard {
    _worker: WorkerGuard,
    filter: reload::Handle<EnvFilter, Registry>,
    env_override: bool,
}

impl fmt::Debug for LogGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LogGuard")
            .field("env_override", &self.env_override)
            .finish_non_exhaustive()
    }
}

impl LogGuard {
    /// Changes the log level at runtime (for example after the user changes it in Settings).
    /// Ignored when [`LOG_ENV_VAR`] is set.
    pub fn set_level(&self, level: LogLevel) {
        if self.env_override {
            return;
        }
        if let Err(e) = self.filter.reload(level_filter(level)) {
            tracing::warn!(error = %e, "could not change the log level");
        }
    }
}

/// The filter for a configured level. The Discord libraries are held back: at debug level
/// they log whole gateway payloads (documentation/19 §4 D2 step 8). [`LOG_ENV_VAR`] can still
/// turn them up.
fn level_filter(level: LogLevel) -> EnvFilter {
    match level {
        LogLevel::Error | LogLevel::Warn => EnvFilter::new(level.as_str()),
        _ => EnvFilter::new(format!(
            "{},serenity=warn,songbird=info,tokio_tungstenite=warn,tungstenite=warn",
            level.as_str()
        )),
    }
}

/// Installs the global subscriber and the [panic hook](install_panic_hook).
pub fn init(opts: &LogOptions) -> Result<LogGuard, LoggingError> {
    // The appender prunes old files before it creates the folder, so create it first.
    std::fs::create_dir_all(&opts.dir).map_err(|source| LoggingError::CreateDir {
        dir: opts.dir.clone(),
        source,
    })?;
    let appender = rolling::Builder::new()
        .rotation(Rotation::DAILY)
        .filename_prefix(&opts.file_prefix)
        .filename_suffix("log")
        .max_log_files(opts.max_files)
        .build(&opts.dir)
        .map_err(|source| LoggingError::Appender {
            dir: opts.dir.clone(),
            source,
        })?;
    let (writer, worker) = tracing_appender::non_blocking(appender);

    let env_filter = std::env::var(LOG_ENV_VAR)
        .ok()
        .and_then(|v| EnvFilter::try_new(v).ok());
    let env_override = env_filter.is_some();
    let filter = env_filter.unwrap_or_else(|| level_filter(opts.level));
    let (filter, handle) = reload::Layer::new(filter);

    let file_layer = tfmt::layer()
        .with_writer(writer)
        .with_ansi(false)
        .with_thread_names(true);
    let memory_layer = tfmt::layer().with_writer(MemoryMaker).with_ansi(false);
    let stderr_layer = opts
        .stderr
        .then(|| tfmt::layer().with_writer(std::io::stderr));

    tracing_subscriber::registry()
        .with(filter)
        .with(file_layer)
        .with(memory_layer)
        .with(stderr_layer)
        .try_init()?;
    install_panic_hook();

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        dir = %opts.dir.display(),
        "logging started"
    );
    Ok(LogGuard {
        _worker: worker,
        filter: handle,
        env_override,
    })
}

/// How many of the latest lines [`recent`] keeps.
pub const RECENT_LINES: usize = 2000;

/// How serious a kept line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineLevel {
    Error,
    Warn,
    Info,
    Debug,
}

/// One logged event as the log file has it (time, level, where from, message).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    /// Counts up by one with every line since the app started.
    pub number: u64,
    pub level: LineLevel,
    pub text: String,
}

#[derive(Default)]
struct Recent {
    lines: VecDeque<LogLine>,
    next: u64,
}

static RECENT: Mutex<Recent> = Mutex::new(Recent {
    lines: VecDeque::new(),
    next: 0,
});

/// The kept lines numbered `from` or higher, oldest first, and the number the next line gets
/// (pass it as `from` next time to get only what is new).
pub fn recent(from: u64) -> (Vec<LogLine>, u64) {
    let recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
    let lines = recent
        .lines
        .iter()
        .filter(|l| l.number >= from)
        .cloned()
        .collect();
    (lines, recent.next)
}

fn remember(level: LineLevel, text: &str) {
    let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
    let number = recent.next;
    recent.next += 1;
    if recent.lines.len() >= RECENT_LINES {
        recent.lines.pop_front();
    }
    recent.lines.push_back(LogLine {
        number,
        level,
        text: text.trim_end().to_owned(),
    });
}

struct MemoryMaker;

impl<'a> tfmt::MakeWriter<'a> for MemoryMaker {
    type Writer = MemoryWriter;

    fn make_writer(&'a self) -> MemoryWriter {
        MemoryWriter {
            level: LineLevel::Info,
        }
    }

    fn make_writer_for(&'a self, meta: &tracing::Metadata<'_>) -> MemoryWriter {
        MemoryWriter::for_event(meta)
    }
}

/// Receives each formatted event from the memory layer (one `write` per event).
struct MemoryWriter {
    level: LineLevel,
}

impl MemoryWriter {
    fn for_event(meta: &tracing::Metadata<'_>) -> Self {
        let level = match *meta.level() {
            tracing::Level::ERROR => LineLevel::Error,
            tracing::Level::WARN => LineLevel::Warn,
            tracing::Level::INFO => LineLevel::Info,
            _ => LineLevel::Debug,
        };
        Self { level }
    }
}

impl std::io::Write for MemoryWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        remember(self.level, &String::from_utf8_lossy(buf));
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Logs every panic (message, location, thread and backtrace) at `error` level, then runs the
/// previously installed hook.
pub fn install_panic_hook() {
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        log_panic(info);
        previous(info);
    }));
}

fn log_panic(info: &PanicHookInfo<'_>) {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("<non-string panic payload>");
    let location = info.location().map(ToString::to_string).unwrap_or_default();
    let thread = std::thread::current();
    let thread = thread.name().unwrap_or("<unnamed>");
    let backtrace = Backtrace::force_capture();
    tracing::error!(target: "panic", %location, thread, "panic: {message}\n{backtrace}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_keeps_the_latest_lines_in_order() {
        let (_, start) = recent(0);
        for i in 0..RECENT_LINES + 5 {
            remember(LineLevel::Warn, &format!("line {i}\n"));
        }
        let (all, next) = recent(0);
        assert_eq!(all.len(), RECENT_LINES);
        assert_eq!(next, start + RECENT_LINES as u64 + 5);
        assert_eq!(
            all.last().unwrap().text,
            format!("line {}", RECENT_LINES + 4)
        );
        assert_eq!(all.last().unwrap().number, next - 1);
        let (new, _) = recent(next - 2);
        assert_eq!(new.len(), 2);
        assert!(recent(next).0.is_empty());
    }
}
