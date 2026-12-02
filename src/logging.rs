//! File logging and the in-memory ring buffer behind the log panel (modelled on tkt).

use std::collections::VecDeque;
use std::fmt::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, fmt as fmt_layer};

/// How many lines the log panel keeps. A first crawl logs one line per directory, so
/// this is sized to keep a whole startup of a large Vault in view.
pub const RING_CAPACITY: usize = 2000;

/// The last log lines, shared with the UI. Cheap to clone: clones share one ring.
#[derive(Debug, Clone, Default)]
pub struct LogBuffer {
    lines: Arc<Mutex<VecDeque<String>>>,
}

impl LogBuffer {
    fn push(&self, line: String) {
        // A poisoned lock means a writer panicked mid-push; losing a line beats
        // panicking inside the logger.
        let Ok(mut lines) = self.lines.lock() else {
            return;
        };
        if lines.len() == RING_CAPACITY {
            lines.pop_front();
        }
        lines.push_back(line);
    }

    /// The retained lines, oldest first.
    pub fn lines(&self) -> Vec<String> {
        self.lines
            .lock()
            .map(|l| l.iter().cloned().collect())
            .unwrap_or_default()
    }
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

/// Feeds lines into the ring, stamped with the time since vlt started: what the panel
/// is for is telling what happened at startup and in which order.
struct RingLayer {
    buffer: LogBuffer,
    started: Instant,
}

impl<S> Layer<S> for RingLayer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut visitor = LineVisitor::default();
        event.record(&mut visitor);
        self.buffer.push(format!(
            "{:>8.3}s {:>5} {}{}",
            self.started.elapsed().as_secs_f64(),
            event.metadata().level(),
            visitor.message,
            visitor.fields
        ));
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
        started: Instant::now(),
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

    fn with_ring(f: impl FnOnce()) -> Vec<String> {
        let buffer = LogBuffer::default();
        let subscriber = tracing_subscriber::registry().with(RingLayer {
            buffer: buffer.clone(),
            started: Instant::now(),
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
        assert!(lines[0].trim_start().starts_with("0.0"), "{:?}", lines[0]);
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
