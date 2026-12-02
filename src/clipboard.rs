//! System clipboard with auto-clear for sensitive values.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use secrecy::{ExposeSecret, SecretString};

/// Where copies go. The real one is the system clipboard; tests use an in-memory one.
trait Backend: Send + Sync {
    /// Puts `text` on the clipboard. A `sensitive` copy asks clipboard history
    /// managers not to record it.
    fn set(&self, text: &str, sensitive: bool) -> Result<(), String>;
    fn get(&self) -> Option<String>;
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

    fn get(&self) -> Option<String> {
        arboard::Clipboard::new().ok()?.get_text().ok()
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

pub struct Clipboard {
    backend: Arc<dyn Backend>,
    clear_after: Duration,
    /// Last sensitive value we put on the clipboard, cleared on exit.
    pending: Option<Arc<SecretString>>,
}

impl Clipboard {
    pub fn new(clear_after: Duration) -> Self {
        Self::with_backend(clear_after, Arc::new(System::default()))
    }

    fn with_backend(clear_after: Duration, backend: Arc<dyn Backend>) -> Self {
        Self {
            backend,
            clear_after,
            pending: None,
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
        if sensitive && !self.clear_after.is_zero() {
            let value = Arc::new(value);
            self.pending = Some(Arc::clone(&value));
            let delay = self.clear_after;
            let backend = Arc::clone(&self.backend);
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                clear_if_unchanged(backend.as_ref(), &value);
            });
        } else {
            self.pending = None;
        }
        Ok(())
    }

    /// Clears the clipboard now if it still holds our last sensitive value.
    pub fn clear_pending(&mut self) {
        if let Some(value) = self.pending.take() {
            clear_if_unchanged(self.backend.as_ref(), &value);
        }
    }
}

fn clear_if_unchanged(backend: &dyn Backend, value: &SecretString) {
    if backend
        .get()
        .is_some_and(|current| current == value.expose_secret())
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

        fn get(&self) -> Option<String> {
            self.content.lock().unwrap().clone()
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
        assert_eq!(backend.get(), None);

        clipboard.copy("s3cret".into(), true).unwrap();
        backend.set("copied elsewhere", false).unwrap();
        clipboard.clear_pending();
        assert_eq!(backend.get().as_deref(), Some("copied elsewhere"));
    }
}
