//! Persistent cache of the path index (paths only, never values), one file per
//! profile, readable only by the current user.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::index::Index;

const FORMAT_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct CacheFile {
    version: u32,
    addr: String,
    index: Index,
}

/// Where the index cache and the log live: `$VLT_CACHE_DIR`, else the
/// platform cache dir (`~/Library/Caches/vlt`, `~/.cache/vlt`).
pub fn default_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("VLT_CACHE_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    directories::ProjectDirs::from("", "", "vlt").map(|d| d.cache_dir().to_path_buf())
}

fn file_for(dir: &Path, profile: &str) -> PathBuf {
    let safe: String = profile
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    dir.join(format!("index-{safe}.json"))
}

/// Loads the cached index for `profile`, ignoring it if it was written for
/// another address or an older format.
pub fn load(dir: &Path, profile: &str, addr: &str) -> Option<Index> {
    let bytes = fs::read(file_for(dir, profile)).ok()?;
    let file: CacheFile = serde_json::from_slice(&bytes)
        .map_err(|e| tracing::warn!("ignoring unreadable index cache: {e}"))
        .ok()?;
    (file.version == FORMAT_VERSION && file.addr == addr).then_some(file.index)
}

/// Atomically writes the index cache with `0600` permissions.
pub fn save(dir: &Path, profile: &str, addr: &str, index: &Index) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let target = file_for(dir, profile);
    let tmp = target.with_extension("json.tmp");
    let json = serde_json::to_vec(&CacheFile {
        version: FORMAT_VERSION,
        addr: addr.to_owned(),
        index: index.clone(),
    })?;

    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    file.write_all(&json)?;
    file.sync_all()?;
    fs::rename(tmp, target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::SecretEntry;
    use std::time::SystemTime;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vlt-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn sample() -> Index {
        Index {
            mounts: vec!["secrets".into()],
            entries: vec![SecretEntry {
                mount: "secrets".into(),
                path: "a/b".into(),
            }],
            unlisted: vec![],
            indexed_at: Some(SystemTime::UNIX_EPOCH),
        }
    }

    #[test]
    fn round_trip_and_address_check() {
        let dir = temp_dir("roundtrip");
        save(&dir, "staging", "https://vault.example", &sample()).unwrap();
        assert_eq!(
            load(&dir, "staging", "https://vault.example"),
            Some(sample())
        );
        assert_eq!(load(&dir, "staging", "https://other.example"), None);
        assert_eq!(load(&dir, "missing", "https://vault.example"), None);
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn cache_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("perms");
        save(&dir, "p/../x", "a", &sample()).unwrap();
        let mode = fs::metadata(file_for(&dir, "p/../x"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(file_for(&dir, "p/../x").starts_with(&dir));
        let _ = fs::remove_dir_all(dir);
    }
}
