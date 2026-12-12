//! Centralized logging for every module — the single place logging is
//! configured. All modules emit via `tracing::` macros; no ad-hoc `println!`.
//!
//! Two layers are ALWAYS on simultaneously (same events to both; console is
//! never muted when the file is on):
//! - stdout layer (console)
//! - rolling file layer writing `$LOG_DIR/app.log`
//!
//! File rotation mirrors Python's `RotatingFileHandler(app.log, maxBytes=10MB,
//! backupCount=5)`: when `app.log` reaches 10MB it is rotated to `app.log.1`
//! (shifting older backups up, dropping `app.log.5`). New files get mode 640.
//!
//! Line format mirrors Python logging:
//! `%(asctime)s [%(levelname)s] %(name)s: %(message)s`
//! e.g. `2026-01-01 12:00:00,000 [INFO] message_gateway_rs::handlers: ...`
//! (`WARNING` is used instead of tracing's `WARN` for exact parity.)
//!
//! `LOG_LEVEL` drives the filter (`DEBUG`/`INFO`/`WARNING`/`ERROR`, also
//! accepts `WARN`); unparsable values fall back to `info`.

use std::{
    fmt,
    fs::{self, File, OpenOptions},
    io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use tracing::{Event, Level, Subscriber};
use tracing_subscriber::{
    EnvFilter,
    fmt::{FmtContext, FormatEvent, FormatFields, format::Writer},
    prelude::*,
    registry::LookupSpan,
};

use crate::config::Config;

const MAX_BYTES: u64 = 10 * 1024 * 1024;
const KEEP_BACKUPS: usize = 5;

/// Python-style event format: `asctime [LEVEL] target: fields`.
/// With `ansi`, timestamps are dimmed and levels colored; the file layer
/// uses `ansi: false` (plain, no escape codes).
#[derive(Debug, Clone, Copy)]
pub struct GatewayFormat {
    pub ansi: bool,
}

impl<S, N> FormatEvent<S, N> for GatewayFormat
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let (level, color) = match *event.metadata().level() {
            Level::ERROR => ("ERROR", "\x1b[31m"),
            Level::WARN => ("WARNING", "\x1b[33m"),
            Level::INFO => ("INFO", "\x1b[32m"),
            Level::DEBUG => ("DEBUG", "\x1b[34m"),
            Level::TRACE => ("TRACE", "\x1b[35m"),
        };
        let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S,%3f");
        if self.ansi {
            write!(
                writer,
                "\x1b[2m{}\x1b[0m [{}{level:<7}\x1b[0m] {}: ",
                ts,
                color,
                event.metadata().target()
            )?;
        } else {
            write!(
                writer,
                "{} [{level:<7}] {}: ",
                ts,
                event.metadata().target()
            )?;
        }
        ctx.field_format().format_fields(writer.by_ref(), event)?;
        writeln!(writer)
    }
}

fn open_log(path: &Path) -> io::Result<File> {
    let f = OpenOptions::new().create(true).append(true).open(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o640))?;
    Ok(f)
}

#[derive(Debug)]
struct RollerState {
    file: File,
    bytes: u64,
}

/// Size-based rotating appender: `$DIR/app.log`, 10MB, keeps 5 backups.
#[derive(Debug, Clone)]
pub struct SizeRollingAppender {
    dir: PathBuf,
    inner: Arc<Mutex<RollerState>>,
}

impl SizeRollingAppender {
    pub fn new(dir: &str) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let path = PathBuf::from(dir).join("app.log");
        let file = open_log(&path)?;
        let bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self {
            dir: PathBuf::from(dir),
            inner: Arc::new(Mutex::new(RollerState { file, bytes })),
        })
    }

    fn rotate_locked(&self, state: &mut RollerState) -> io::Result<()> {
        for i in (1..=KEEP_BACKUPS).rev() {
            let from = if i == 1 {
                self.dir.join("app.log")
            } else {
                self.dir.join(format!("app.log.{}", i - 1))
            };
            if from.exists() {
                fs::rename(&from, &self.dir.join(format!("app.log.{i}")))?;
            }
        }
        state.file = open_log(&self.dir.join("app.log"))?;
        state.bytes = 0;
        Ok(())
    }
}

fn lock_err() -> io::Error {
    io::Error::new(io::ErrorKind::Other, "log lock poisoned")
}

/// Per-event writer handle handed to the fmt layer.
pub struct RollerHandle {
    appender: SizeRollingAppender,
}

impl io::Write for RollerHandle {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut state = self.appender.inner.lock().map_err(|_| lock_err())?;
        // Mirror RotatingFileHandler: roll over when the file has reached
        // maxBytes, then write to the fresh file.
        if state.bytes >= MAX_BYTES {
            self.appender.rotate_locked(&mut state)?;
        }
        let n = state.file.write(buf)?;
        state.bytes += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.appender
            .inner
            .lock()
            .map_err(|_| lock_err())?
            .file
            .flush()
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for SizeRollingAppender {
    type Writer = RollerHandle;

    fn make_writer(&'a self) -> Self::Writer {
        RollerHandle {
            appender: self.clone(),
        }
    }
}

fn normalize_level(raw: &str) -> String {
    match raw.to_ascii_uppercase().as_str() {
        "WARNING" | "WARN" => "warn".to_string(),
        "DEBUG" => "debug".to_string(),
        "INFO" => "info".to_string(),
        "ERROR" => "error".to_string(),
        "TRACE" => "trace".to_string(),
        other => other.to_lowercase(),
    }
}

/// Install the global logger: stdout layer + file layer, both always on.
/// Falls back to stdout-only if `$LOG_DIR` cannot be created.
pub fn init(config: &Config) {
    let filter =
        EnvFilter::try_new(normalize_level(&config.log_level)).unwrap_or_else(|_| EnvFilter::new("info"));
    let stdout_layer = tracing_subscriber::fmt::layer()
        .event_format(GatewayFormat { ansi: true })
        .with_ansi(true)
        .with_writer(std::io::stdout);

    match SizeRollingAppender::new(&config.log_dir) {
        Ok(appender) => {
            let file_layer = tracing_subscriber::fmt::layer()
                .event_format(GatewayFormat { ansi: false })
                .with_ansi(false)
                .with_writer(appender);
            tracing_subscriber::registry()
                .with(filter)
                .with(stdout_layer)
                .with(file_layer)
                .init();
            tracing::info!("File logging enabled: {}/app.log", config.log_dir);
        }
        Err(e) => {
            tracing_subscriber::registry()
                .with(filter)
                .with(stdout_layer)
                .init();
            tracing::warn!(
                "Could not set up file logging in {}: {e}; console only",
                config.log_dir
            );
        }
    }
}
