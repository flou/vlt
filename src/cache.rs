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

/// The cache file of `profile` in `dir`, whether it exists or not.
pub fn path(dir: &Path, profile: &str) -> PathBuf {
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

/// What is saved for a profile, as [`inspect`] finds it.
#[derive(Debug, PartialEq)]
pub enum Saved {
    Missing,
    Found(Index),
    /// Written for this other address, so not used.
    OtherAddr(String),
    /// Written by an older vlt, so not used.
    OldFormat,
    Unreadable(String),
}

/// The fields every format version has, read first so an older file is told
/// apart from a broken one.
#[derive(Deserialize)]
struct Header {
    version: u32,
    addr: String,
}

/// Reads the saved index of `profile` and says whether it can be used for `addr`.
pub fn inspect(dir: &Path, profile: &str, addr: &str) -> Saved {
    let bytes = match fs::read(path(dir, profile)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Saved::Missing,
        Err(e) => return Saved::Unreadable(e.to_string()),
    };
    let header: Header = match serde_json::from_slice(&bytes) {
        Ok(header) => header,
        Err(e) => return Saved::Unreadable(e.to_string()),
    };
    if header.version != FORMAT_VERSION {
        return Saved::OldFormat;
    }
    if header.addr != addr {
        return Saved::OtherAddr(header.addr);
    }
    match serde_json::from_slice::<CacheFile>(&bytes) {
        Ok(file) => Saved::Found(file.index),
        Err(e) => Saved::Unreadable(e.to_string()),
    }
}

/// Loads the cached index for `profile`, ignoring it if it was written for
/// another address or an older format.
pub fn load(dir: &Path, profile: &str, addr: &str) -> Option<Index> {
    match inspect(dir, profile, addr) {
        Saved::Found(index) => Some(index),
        Saved::Unreadable(e) => {
            tracing::warn!("ignoring unreadable index cache: {e}");
            None
        }
        Saved::Missing | Saved::OtherAddr(_) | Saved::OldFormat => None,
    }
}

/// Atomically writes the index cache with `0600` permissions.
pub fn save(dir: &Path, profile: &str, addr: &str, index: &Index) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let target = path(dir, profile);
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

    #[test]
    fn inspect_tells_why_an_index_is_not_used() {
        let dir = temp_dir("inspect");
        assert_eq!(inspect(&dir, "p", "a"), Saved::Missing);
        save(&dir, "p", "a", &sample()).unwrap();
        assert_eq!(inspect(&dir, "p", "a"), Saved::Found(sample()));
        assert_eq!(inspect(&dir, "p", "b"), Saved::OtherAddr("a".into()));
        fs::write(path(&dir, "p"), r#"{"version":0,"addr":"a","old":[]}"#).unwrap();
        assert_eq!(inspect(&dir, "p", "a"), Saved::OldFormat);
        fs::write(path(&dir, "p"), "not json").unwrap();
        assert!(matches!(inspect(&dir, "p", "a"), Saved::Unreadable(_)));
        assert_eq!(load(&dir, "p", "a"), None);
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn cache_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("perms");
        save(&dir, "p/../x", "a", &sample()).unwrap();
        let mode = fs::metadata(path(&dir, "p/../x"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(path(&dir, "p/../x").starts_with(&dir));
        let _ = fs::remove_dir_all(dir);
    }
}
