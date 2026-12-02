//! System clipboard with auto-clear for sensitive values.

use std::sync::{Arc, Mutex, TryLockError};
use std::time::Duration;

use secrecy::{ExposeSecret, SecretString};
use zeroize::Zeroizing;

/// Where copies go. The real one is the system clipboard; tests use an in-memory one.
trait Backend: Send + Sync {
    /// Puts `text` on the clipboard. A `sensitive` copy asks clipboard history
    /// managers not to record it.
    fn set(&self, text: &str, sensitive: bool) -> Result<(), String>;
    /// The current text. It may be our own secret read back, so it is zeroized on drop.
    fn get(&self) -> Option<Zeroizing<String>>;
    fn clear(&self);
}

/// The system clipboard, through arboard.
#[derive(Default)]
struct System {
    /// Kept alive so the clipboard content survives on X11/Wayland, where the
    /// process that set it has to serve it.
    owner: Mutex<Option<arboard::Clipboard>>,
}

impl Backend for System {
    fn set(&self, text: &str, sensitive: bool) -> Result<(), String> {
        let mut owner = self.owner.lock().unwrap_or_else(|e| e.into_inner());
        if owner.is_none() {
            *owner = Some(arboard::Clipboard::new().map_err(|e| e.to_string())?);
        }
        let cb = owner.as_mut().expect("initialized above");
        let set = cb.set();
        let set = if sensitive {
            exclude_from_history(set)
        } else {
            set
        };
        set.text(text).map_err(|e| e.to_string())
    }

    fn get(&self) -> Option<Zeroizing<String>> {
        arboard::Clipboard::new()
            .ok()?
            .get_text()
            .ok()
            .map(Zeroizing::new)
    }

    fn clear(&self) {
        if let Ok(mut cb) = arboard::Clipboard::new() {
            let _ = cb.clear();
        }
    }
}

/// Marks a copy with each platform's "don't record this" convention, so clipboard
/// managers (Maccy, Paste, Klipper, Windows clipboard history and cloud sync) that
/// honour it never store the secret. Auto-clear only empties the live clipboard;
/// it can't reach a history that already took a copy.
#[cfg(target_os = "macos")]
fn exclude_from_history(set: arboard::Set<'_>) -> arboard::Set<'_> {
    use arboard::SetExtApple;
    // org.nspasteboard.ConcealedType
    set.exclude_from_history()
}

#[cfg(windows)]
fn exclude_from_history(set: arboard::Set<'_>) -> arboard::Set<'_> {
    use arboard::SetExtWindows;
    // Covers both the local history and cloud sync; arboard advises against
    // combining it with the narrower flags.
    set.exclude_from_monitoring()
}

#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "android", target_os = "emscripten"))
))]
fn exclude_from_history(set: arboard::Set<'_>) -> arboard::Set<'_> {
    use arboard::SetExtLinux;
    // x-kde-passwordManagerHint, on X11 and Wayland.
    set.exclude_from_history()
}

#[cfg(not(any(
    windows,
    all(unix, not(any(target_os = "android", target_os = "emscripten")))
)))]
fn exclude_from_history(set: arboard::Set<'_>) -> arboard::Set<'_> {
    set
}

/// The last sensitive value we put on the clipboard, to clear on exit. Shared with
/// [`ExitGuard`] so a panic hook can reach it.
type Pending = Arc<Mutex<Option<Arc<SecretString>>>>;

pub struct Clipboard {
    backend: Arc<dyn Backend>,
    clear_after: Duration,
    pending: Pending,
}

impl Clipboard {
    pub fn new(clear_after: Duration) -> Self {
        Self::with_backend(clear_after, Arc::new(System::default()))
    }

    fn with_backend(clear_after: Duration, backend: Arc<dyn Backend>) -> Self {
        Self {
            backend,
            clear_after,
            pending: Pending::default(),
        }
    }

    pub fn clear_after(&self) -> Duration {
        self.clear_after
    }

    pub fn set_clear_after(&mut self, clear_after: Duration) {
        self.clear_after = clear_after;
    }

    pub fn copy(&mut self, value: SecretString, sensitive: bool) -> Result<(), String> {
        self.backend.set(value.expose_secret(), sensitive)?;
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if sensitive && !self.clear_after.is_zero() {
            let value = Arc::new(value);
            *pending = Some(Arc::clone(&value));
            let delay = self.clear_after;
            let backend = Arc::clone(&self.backend);
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                // arboard talks to the display server or the pasteboard
                // synchronously; keep that off the async workers.
                let _ = tokio::task::spawn_blocking(move || {
                    clear_if_unchanged(backend.as_ref(), &value);
                })
                .await;
            });
        } else {
            *pending = None;
        }
        Ok(())
    }

    /// Clears the clipboard now if it still holds our last sensitive value.
    pub fn clear_pending(&mut self) {
        let value = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(value) = value {
            clear_if_unchanged(self.backend.as_ref(), &value);
        }
    }

    /// A handle that clears the pending value from somewhere `Clipboard` can't be
    /// reached, such as a panic hook.
    pub fn exit_guard(&self) -> ExitGuard {
        ExitGuard {
            backend: Arc::clone(&self.backend),
            pending: Arc::clone(&self.pending),
        }
    }
}

impl Drop for Clipboard {
    /// Every way out of the TUI drops the clipboard, an error or an unwinding panic
    /// included, so the secret never outlives vlt.
    fn drop(&mut self) {
        self.clear_pending();
    }
}

/// Clears the pending value on the way out of a panic. See [`Clipboard::exit_guard`].
#[derive(Clone)]
pub struct ExitGuard {
    backend: Arc<dyn Backend>,
    pending: Pending,
}

impl ExitGuard {
    /// Clears the clipboard if it still holds our last sensitive value. Safe in a
    /// panic hook: it never waits for the lock (the panicking thread may hold it)
    /// and reads through a poisoned one.
    pub fn clear_now(&self) {
        let value = match self.pending.try_lock() {
            Ok(mut pending) => pending.take(),
            Err(TryLockError::Poisoned(e)) => e.into_inner().take(),
            Err(TryLockError::WouldBlock) => return,
        };
        if let Some(value) = value {
            clear_if_unchanged(self.backend.as_ref(), &value);
        }
    }
}

fn clear_if_unchanged(backend: &dyn Backend, value: &SecretString) {
    if backend
        .get()
        .is_some_and(|current| current.as_str() == value.expose_secret())
    {
        backend.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// An in-memory clipboard that records whether each copy asked to stay out of
    /// clipboard history.
    #[derive(Default)]
    struct Fake {
        content: Mutex<Option<String>>,
        sets: Mutex<Vec<(String, bool)>>,
    }

    impl Backend for Fake {
        fn set(&self, text: &str, sensitive: bool) -> Result<(), String> {
            *self.content.lock().unwrap() = Some(text.to_owned());
            self.sets.lock().unwrap().push((text.to_owned(), sensitive));
            Ok(())
        }

        fn get(&self) -> Option<Zeroizing<String>> {
            self.content.lock().unwrap().clone().map(Zeroizing::new)
        }

        fn clear(&self) {
            *self.content.lock().unwrap() = None;
        }
    }

    fn fake(clear_after: Duration) -> (Clipboard, Arc<Fake>) {
        let backend = Arc::new(Fake::default());
        let clipboard = Clipboard::with_backend(clear_after, backend.clone());
        (clipboard, backend)
    }

    #[tokio::test]
    async fn sensitive_copies_ask_to_skip_clipboard_history() {
        let (mut clipboard, backend) = fake(Duration::from_secs(30));
        clipboard.copy("s3cret".into(), true).unwrap();
        assert_eq!(
            *backend.sets.lock().unwrap(),
            vec![("s3cret".to_owned(), true)]
        );
    }

    #[tokio::test]
    async fn sensitive_copies_skip_history_even_when_clearing_is_off() {
        let (mut clipboard, backend) = fake(Duration::ZERO);
        clipboard.copy("s3cret".into(), true).unwrap();
        assert_eq!(
            *backend.sets.lock().unwrap(),
            vec![("s3cret".to_owned(), true)]
        );
    }

    #[tokio::test]
    async fn plain_copies_stay_in_clipboard_history() {
        let (mut clipboard, backend) = fake(Duration::from_secs(30));
        clipboard.copy("secret/app/db".into(), false).unwrap();
        assert_eq!(
            *backend.sets.lock().unwrap(),
            vec![("secret/app/db".to_owned(), false)]
        );
    }

    #[tokio::test]
    async fn clear_pending_clears_only_our_value() {
        let (mut clipboard, backend) = fake(Duration::from_secs(30));
        clipboard.copy("s3cret".into(), true).unwrap();
        clipboard.clear_pending();
        assert!(backend.get().is_none());

        clipboard.copy("s3cret".into(), true).unwrap();
        backend.set("copied elsewhere", false).unwrap();
        clipboard.clear_pending();
        assert_eq!(
            backend.get().as_deref().map(String::as_str),
            Some("copied elsewhere")
        );
    }

    #[tokio::test]
    async fn dropping_the_clipboard_clears_a_pending_secret() {
        let (mut clipboard, backend) = fake(Duration::from_secs(30));
        clipboard.copy("s3cret".into(), true).unwrap();
        drop(clipboard);
        assert!(backend.get().is_none());
    }

    #[tokio::test]
    async fn the_exit_guard_clears_only_our_value() {
        let (mut clipboard, backend) = fake(Duration::from_secs(30));
        let guard = clipboard.exit_guard();
        clipboard.copy("s3cret".into(), true).unwrap();
        guard.clear_now();
        assert!(backend.get().is_none());

        clipboard.copy("s3cret".into(), true).unwrap();
        backend.set("copied elsewhere", false).unwrap();
        guard.clear_now();
        assert_eq!(
            backend.get().as_deref().map(String::as_str),
            Some("copied elsewhere")
        );
    }

    #[tokio::test]
    async fn the_exit_guard_clears_through_a_poisoned_lock() {
        let (mut clipboard, backend) = fake(Duration::from_secs(30));
        let guard = clipboard.exit_guard();
        clipboard.copy("s3cret".into(), true).unwrap();
        let pending = Arc::clone(&clipboard.pending);
        let _ = std::thread::spawn(move || {
            let _held = pending.lock().unwrap();
            panic!("poison the lock");
        })
        .join();
        assert!(clipboard.pending.is_poisoned());
        guard.clear_now();
        assert!(backend.get().is_none());
    }

    #[tokio::test]
    async fn the_exit_guard_never_blocks_on_a_held_lock() {
        let (mut clipboard, backend) = fake(Duration::from_secs(30));
        let guard = clipboard.exit_guard();
        clipboard.copy("s3cret".into(), true).unwrap();
        // A panic can strike while this thread holds the lock; waiting on it from
        // the panic hook would hang the process instead of letting it exit.
        let _held = clipboard.pending.lock().unwrap();
        guard.clear_now();
        assert_eq!(backend.get().as_deref().map(String::as_str), Some("s3cret"));
    }

    #[tokio::test(start_paused = true)]
    async fn the_delayed_clear_runs_after_the_delay() {
        let (mut clipboard, backend) = fake(Duration::from_secs(30));
        clipboard.copy("s3cret".into(), true).unwrap();
        tokio::time::sleep(Duration::from_secs(29)).await;
        assert_eq!(backend.get().as_deref().map(String::as_str), Some("s3cret"));
        tokio::time::sleep(Duration::from_secs(2)).await;
        // The clear itself runs on the blocking pool.
        for _ in 0..200 {
            if backend.get().is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
            tokio::task::yield_now().await;
        }
        assert!(backend.get().is_none());
    }
}
