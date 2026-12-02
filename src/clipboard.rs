//! System clipboard with auto-clear for sensitive values.

use std::sync::Arc;
use std::time::Duration;

use secrecy::{ExposeSecret, SecretString};

pub struct Clipboard {
    /// Kept alive so the clipboard content survives on X11/Wayland.
    inner: Option<arboard::Clipboard>,
    clear_after: Duration,
    /// Last sensitive value we put on the clipboard, cleared on exit.
    pending: Option<Arc<SecretString>>,
}

impl Clipboard {
    pub fn new(clear_after: Duration) -> Self {
        Self {
            inner: None,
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
        if self.inner.is_none() {
            self.inner = Some(arboard::Clipboard::new().map_err(|e| e.to_string())?);
        }
        let cb = self.inner.as_mut().expect("initialized above");
        cb.set_text(value.expose_secret().to_owned())
            .map_err(|e| e.to_string())?;
        if sensitive && !self.clear_after.is_zero() {
            let value = Arc::new(value);
            self.pending = Some(Arc::clone(&value));
            let delay = self.clear_after;
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                clear_if_unchanged(&value);
            });
        } else {
            self.pending = None;
        }
        Ok(())
    }

    /// Clears the clipboard now if it still holds our last sensitive value.
    pub fn clear_pending(&mut self) {
        if let Some(value) = self.pending.take() {
            clear_if_unchanged(&value);
        }
    }
}

fn clear_if_unchanged(value: &SecretString) {
    let Ok(mut cb) = arboard::Clipboard::new() else {
        return;
    };
    if cb
        .get_text()
        .is_ok_and(|current| current == value.expose_secret())
    {
        let _ = cb.clear();
    }
}
