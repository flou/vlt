//! File logging and the in-memory ring buffer behind the log panel (modelled on tkt).

use std::collections::VecDeque;
use std::fmt::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, fmt as fmt_layer};

/// How many lines the log panel keeps. A first crawl logs one line per directory, so
/// this is sized to keep a whole startup of a large Vault in view.
pub const RING_CAPACITY: usize = 2000;

/// One retained log line. The level is stored beside the text because the time of day
/// prefix grows with the session, so the level cannot be found at a fixed column.
/// Cloning is cheap: the text is shared.
#[derive(Debug, Clone)]
pub struct LogEntry {
    pub level: Level,
    pub text: Arc<str>,
    /// `text.chars().count()`, computed once so wrapping math needs no rescan.
    pub chars: usize,
}

impl LogEntry {
    pub fn new(level: Level, text: Arc<str>) -> Self {
        let chars = text.chars().count();
        Self { level, text, chars }
    }
}

/// The last log lines, shared with the UI. Cheap to clone: clones share one ring.
#[derive(Debug, Clone, Default)]
pub struct LogBuffer {
    lines: Arc<Mutex<VecDeque<LogEntry>>>,
}

impl LogBuffer {
    fn push(&self, level: Level, line: String) {
        let entry = LogEntry::new(level, line.into());
        // A poisoned lock means a writer panicked mid-push; losing a line beats
        // panicking inside the logger.
        let Ok(mut lines) = self.lines.lock() else {
            return;
        };
        if lines.len() == RING_CAPACITY {
            lines.pop_front();
        }
        lines.push_back(entry);
    }

    /// The retained entries, oldest first. Only reference counts are copied.
    pub fn entries(&self) -> Vec<LogEntry> {
        self.lines
            .lock()
            .map(|l| l.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// The retained lines, oldest first.
    pub fn lines(&self) -> Vec<Arc<str>> {
        self.entries().into_iter().map(|e| e.text).collect()
    }
}

/// The local time of day with milliseconds, `14:32:07.123`: 12 columns, so that a log
/// line can be matched with a Vault audit entry or another tool's output.
fn clock() -> String {
    jiff::ZonedDateTime::now()
        .strftime("%H:%M:%S%.3f")
        .to_string()
}

/// `14:32:07.123  INFO message`. Only the stamp's length is relied on (the log panel
/// indents wrapped lines past it), so it is fixed at 12 columns.
fn format_line(stamp: &str, level: Level, message: &str, fields: &str) -> String {
    format!("{stamp} {level:>5} {message}{fields}")
}

/// Collects an event's message and fields into one line.
#[derive(Default)]
struct LineVisitor {
    message: String,
    fields: String,
}

impl Visit for LineVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.message, "{value:?}");
        } else {
            let _ = write!(self.fields, " {}={value:?}", field.name());
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message.push_str(value);
        } else {
            let _ = write!(self.fields, " {}={value}", field.name());
        }
    }
}

/// Feeds lines into the ring, stamped with the local time of day.
struct RingLayer {
    buffer: LogBuffer,
}

impl<S> Layer<S> for RingLayer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut visitor = LineVisitor::default();
        event.record(&mut visitor);
        let level = *event.metadata().level();
        self.buffer.push(
            level,
            format_line(&clock(), level, &visitor.message, &visitor.fields),
        );
    }
}

/// Keeps the file writer alive (dropping it flushes and stops it) and hands out the
/// ring buffer.
pub struct LogHandle {
    _appender: Option<tracing_appender::non_blocking::WorkerGuard>,
    pub path: Option<PathBuf>,
    pub buffer: LogBuffer,
}

/// Creates `dir/vlt.log` readable only by the current user (the directory too) and
/// tightens an existing looser one: at debug level the log lists every requested
/// secret path. Doubles as the probe that a read-only directory reports no log file
/// instead of a wrong path.
fn open_log_file(dir: &Path) -> Option<PathBuf> {
    crate::cache::ensure_private_dir(dir).ok()?;
    let path = dir.join("vlt.log");
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(&path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = file.metadata().ok()?.permissions().mode();
        if mode & 0o077 != 0 {
            file.set_permissions(std::fs::Permissions::from_mode(0o600))
                .ok()?;
        }
    }
    drop(file);
    Some(path)
}

/// Installs the subscriber: `dir/vlt.log` at `$RUST_LOG` (default info), and the ring
/// at debug, so the panel shows every request.
pub fn init(dir: Option<&Path>) -> LogHandle {
    let buffer = LogBuffer::default();
    let ring = RingLayer {
        buffer: buffer.clone(),
    };
    let file = dir.and_then(|dir| Some((dir.to_path_buf(), open_log_file(dir)?)));
    let (file_layer, appender, path) = match file {
        Some((dir, path)) => {
            let (writer, guard) =
                tracing_appender::non_blocking(tracing_appender::rolling::never(dir, "vlt.log"));
            let layer = fmt_layer::layer().with_writer(writer).with_ansi(false);
            (Some(layer), Some(guard), Some(path))
        }
        None => (None, None, None),
    };
    let file_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("vlt=info"));
    let _ = tracing_subscriber::registry()
        .with(ring.with_filter(EnvFilter::new("warn,vlt=debug")))
        .with(file_layer.map(|l| l.with_filter(file_filter)))
        .try_init();
    LogHandle {
        _appender: appender,
        path,
        buffer,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_ring(f: impl FnOnce()) -> Vec<Arc<str>> {
        let buffer = LogBuffer::default();
        let subscriber = tracing_subscriber::registry().with(RingLayer {
            buffer: buffer.clone(),
        });
        tracing::subscriber::with_default(subscriber, f);
        buffer.lines()
    }

    #[test]
    fn lines_carry_level_message_and_fields() {
        let lines = with_ring(|| {
            tracing::info!("hello");
            tracing::warn!(count = 3, "careful");
        });
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with(" INFO hello"), "{:?}", lines[0]);
        assert!(
            lines[1].ends_with(" WARN careful count=3"),
            "{:?}",
            lines[1]
        );
        let stamp = &lines[0][..12];
        let b = stamp.as_bytes();
        assert!(
            b[2] == b':' && b[5] == b':' && b[8] == b'.',
            "a local HH:MM:SS.mmm stamp, got {:?}",
            lines[0]
        );
    }

    #[test]
    fn entries_keep_their_level_and_char_count() {
        let buffer = LogBuffer::default();
        for stamp in ["00:00:01.500", "23:59:59.999"] {
            buffer.push(Level::ERROR, format_line(stamp, Level::ERROR, "boom", ""));
        }
        let entries = buffer.entries();
        assert!(entries.iter().all(|e| e.level == Level::ERROR));
        assert!(entries[1].text.starts_with("23:59:59.999 ERROR boom"));
        assert_eq!(entries[1].chars, entries[1].text.chars().count());
    }

    #[test]
    fn ring_events_record_their_level() {
        let buffer = LogBuffer::default();
        let subscriber = tracing_subscriber::registry().with(RingLayer {
            buffer: buffer.clone(),
        });
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!("w");
            tracing::debug!("d");
        });
        let levels: Vec<Level> = buffer.entries().iter().map(|e| e.level).collect();
        assert_eq!(levels, [Level::WARN, Level::DEBUG]);
    }

    #[cfg(unix)]
    fn mode_of(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vlt-log-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[cfg(unix)]
    #[test]
    fn log_file_and_dir_are_private() {
        let dir = scratch("fresh");
        let path = open_log_file(&dir).unwrap();
        assert_eq!(mode_of(&dir), 0o700);
        assert_eq!(mode_of(&path), 0o600);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_loose_existing_log_file_and_dir_are_tightened() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("loose");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let log = dir.join("vlt.log");
        std::fs::write(&log, "old\n").unwrap();
        std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o644)).unwrap();
        open_log_file(&dir).unwrap();
        assert_eq!(mode_of(&dir), 0o700);
        assert_eq!(mode_of(&log), 0o600);
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "old\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_ring_is_bounded_and_keeps_the_newest() {
        let lines = with_ring(|| {
            for i in 0..RING_CAPACITY + 5 {
                tracing::info!("line {i}");
            }
        });
        assert_eq!(lines.len(), RING_CAPACITY);
        assert!(lines[0].ends_with("line 5"), "{:?}", lines[0]);
    }
}
