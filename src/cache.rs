//! Persistent cache of the path index (paths only, never values), one file per
//! profile, readable only by the current user.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::index::Index;

const FORMAT_VERSION: u32 = 1;

/// The part of the file that is read back once [`Header`] has accepted it.
#[derive(Deserialize)]
struct CacheFile {
    index: Index,
}

/// [`CacheFile`] as written: borrows the index, so saving does not copy it.
#[derive(Serialize)]
struct CacheFileRef<'a> {
    version: u32,
    addr: &'a str,
    index: &'a Index,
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
        Ok(mut file) => {
            // Lookups binary-search `entries`, so a hand-edited or damaged file must
            // not be trusted to be ordered.
            file.index.entries.sort_unstable();
            file.index.entries.dedup();
            Saved::Found(file.index)
        }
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

/// Creates `dir` (and parents) readable only by the current user, and tightens an
/// existing one that is ours and looser. The cache holds secret paths and the log can
/// too, so neither may be listable by other users. A directory owned by someone else
/// or with the sticky bit (a shared `/tmp`) is left alone: it is not ours to change.
pub(crate) fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let meta = fs::metadata(dir)?;
        // SAFETY: geteuid has no preconditions and cannot fail.
        let ours = meta.uid() == unsafe { libc::geteuid() };
        let mode = meta.permissions().mode();
        if ours && mode & 0o1000 == 0 && mode & 0o077 != 0 {
            fs::set_permissions(dir, fs::Permissions::from_mode(mode & 0o700))?;
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
    }
}

/// A temp file name no other writer, nor a leftover, can share.
fn unique_tmp(target: &Path) -> PathBuf {
    use std::hash::{BuildHasher, Hasher};
    let random = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    target.with_extension(format!("json.{}.{random:016x}.tmp", std::process::id()))
}

/// Atomically writes the index cache with `0600` permissions.
pub fn save(dir: &Path, profile: &str, addr: &str, index: &Index) -> io::Result<()> {
    ensure_private_dir(dir)?;
    let target = path(dir, profile);
    let json = serde_json::to_vec(&CacheFileRef {
        version: FORMAT_VERSION,
        addr,
        index,
    })?;

    // `create_new` so the file is always ours and gets the `0600` mode: a leftover or
    // racing temp file with looser permissions would keep them through the rename.
    let mut attempts = 0;
    let (tmp, mut file) = loop {
        let tmp = unique_tmp(&target);
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && attempts < 5 => attempts += 1,
            Err(e) => return Err(e),
        }
    };
    let written = file
        .write_all(&json)
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&tmp, &target));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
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

    #[test]
    fn a_hand_edited_cache_is_sorted_and_deduplicated_on_load() {
        let dir = temp_dir("unsorted");
        fs::create_dir_all(&dir).unwrap();
        let e = |p: &str| serde_json::json!({"mount": "secrets", "path": p});
        let file = serde_json::json!({
            "version": FORMAT_VERSION,
            "addr": "a",
            "index": {
                "mounts": ["secrets"],
                "entries": [e("z"), e("a"), e("z"), e("m"), e("a")],
                "unlisted": [],
                "indexed_at": null,
            },
        });
        fs::write(path(&dir, "p"), file.to_string()).unwrap();
        let Saved::Found(index) = inspect(&dir, "p", "a") else {
            panic!("cache not found");
        };
        let paths: Vec<_> = index.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["a", "m", "z"]);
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

    #[cfg(unix)]
    fn mode_of(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(p).unwrap().permissions().mode() & 0o7777
    }

    #[cfg(unix)]
    fn set_mode(p: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn save_creates_a_private_dir() {
        let dir = temp_dir("newdir").join("nested");
        save(&dir, "p", "a", &sample()).unwrap();
        assert_eq!(mode_of(&dir), 0o700);
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn save_tightens_a_loose_existing_dir() {
        let dir = temp_dir("loosedir");
        fs::create_dir_all(&dir).unwrap();
        set_mode(&dir, 0o755);
        save(&dir, "p", "a", &sample()).unwrap();
        assert_eq!(mode_of(&dir), 0o700);
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_sticky_shared_dir_is_left_alone() {
        let dir = temp_dir("sticky");
        fs::create_dir_all(&dir).unwrap();
        set_mode(&dir, 0o1777);
        ensure_private_dir(&dir).unwrap();
        assert_eq!(mode_of(&dir), 0o1777);
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_stale_loose_tmp_file_cannot_loosen_the_cache() {
        let dir = temp_dir("staletmp");
        fs::create_dir_all(&dir).unwrap();
        let stale = path(&dir, "p").with_extension("json.tmp");
        fs::write(&stale, "old").unwrap();
        set_mode(&stale, 0o644);
        save(&dir, "p", "a", &sample()).unwrap();
        assert_eq!(mode_of(&path(&dir, "p")), 0o600);
        // Only our own temp file is cleaned up; the unrelated stale one stays.
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "tmp") && *p != stale)
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        let _ = fs::remove_dir_all(dir);
    }
}
