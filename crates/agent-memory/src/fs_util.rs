//! Internal filesystem and hashing utilities.

use std::fmt::Write as _;
use std::fs::{self, File, Metadata, OpenOptions, TryLockError};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

use sha2::{Digest as _, Sha256};
use tempfile::NamedTempFile;

use crate::error::{Error, Result, storage_error};
use crate::model::MemoryScope;
use crate::paths::StorePaths;

/// A Markdown file discovered in a memories directory.
pub(crate) struct MarkdownEntry {
    pub(crate) slug: String,
    pub(crate) path: PathBuf,
    pub(crate) metadata: Metadata,
}

/// Exclusive advisory file lock backed by an open OS file descriptor.
///
/// The underlying OS file lock is unlocked and closed when dropped.
#[derive(Debug)]
pub(crate) struct FileLock {
    file: File,
    path: PathBuf,
}

impl FileLock {
    /// Acquires an exclusive advisory lock on `path`, blocking until available.
    pub(crate) fn acquire_blocking(path: &Path, override_name: &'static str) -> Result<Self> {
        let file = open_lock_file(path, override_name)?;
        file.lock()
            .map_err(|err| storage_error("acquire lock", path, override_name, err))?;
        Ok(Self {
            file,
            path: path.to_path_buf(),
        })
    }

    /// Attempts a non-blocking exclusive advisory lock on `path`.
    pub(crate) fn try_acquire(path: &Path, override_name: &'static str) -> Result<Self> {
        let file = open_lock_file(path, override_name)?;
        match file.try_lock() {
            Ok(()) => Ok(Self {
                file,
                path: path.to_path_buf(),
            }),
            Err(TryLockError::WouldBlock) => Err(Error::LockContended(path.to_path_buf())),
            Err(TryLockError::Error(err)) => {
                Err(storage_error("acquire lock", path, override_name, err))
            }
        }
    }

    /// Returns the lock file path.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        // Explicitly unlock before closing so a concurrent `fork` before `exec` cannot keep the
        // open file description locked past drop.
        _ = self.file.unlock();
    }
}

/// Writes `content` to `path` atomically via a sibling temporary file and rename.
pub(crate) fn atomic_write(path: &Path, content: &[u8], scope: MemoryScope) -> Result<()> {
    let temp = write_temp_file(path, content, scope)?;
    temp.persist(path).map_err(|err| {
        storage_error("replace file", path, scope.directory_override(), err.error)
    })?;
    Ok(())
}

/// Atomically creates `path` with `content`, returning [`Error::AlreadyExists`] if it exists.
pub(crate) fn atomic_create_new(
    path: &Path,
    content: &[u8],
    slug: &str,
    scope: MemoryScope,
) -> Result<()> {
    let temp = write_temp_file(path, content, scope)?;
    temp.persist_noclobber(path).map_err(|err| {
        if err.error.kind() == io::ErrorKind::AlreadyExists {
            Error::AlreadyExists(slug.to_owned())
        } else {
            storage_error("create memory", path, scope.directory_override(), err.error)
        }
    })?;
    Ok(())
}

/// Lists Markdown files in the scope's memories directory, returning an empty list if absent.
pub(crate) fn list_markdown_files(
    paths: &StorePaths,
    scope: MemoryScope,
) -> Result<Vec<MarkdownEntry>> {
    let dir = paths.memories_dir(scope)?;
    let list_error = |err| storage_error("list memories in", &dir, scope.directory_override(), err);
    let entries = match fs::read_dir(&dir) {
        Ok(iter) => iter,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(list_error(err)),
    };

    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(list_error)?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
            continue;
        }
        let Some(slug) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let metadata = match fs::metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(storage_error(
                    "inspect memory",
                    &path,
                    scope.directory_override(),
                    err,
                ));
            }
        };
        if !metadata.is_file() {
            continue;
        }
        files.push(MarkdownEntry {
            slug: slug.to_owned(),
            path,
            metadata,
        });
    }

    Ok(files)
}

/// Computes the lowercase hexadecimal SHA-256 digest of `bytes`.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Returns the first `len` lowercase hex characters of the SHA-256 digest.
pub(crate) fn sha256_prefix(bytes: &[u8], len: usize) -> String {
    let hex = sha256_hex(bytes);
    hex[..len.min(hex.len())].to_owned()
}

/// Returns the file modification time in nanoseconds since the Unix epoch.
pub(crate) fn mtime_ns(meta: &Metadata) -> io::Result<i64> {
    let modified = meta.modified()?;
    match modified.duration_since(UNIX_EPOCH) {
        Ok(dur) => Ok(i64::try_from(dur.as_nanos()).unwrap_or(i64::MAX)),
        Err(err) => {
            let neg = i64::try_from(err.duration().as_nanos()).unwrap_or(i64::MAX);
            Ok(neg.saturating_neg())
        }
    }
}

/// Runs `git -C <cwd> <args...>` and returns trimmed non-empty UTF-8 stdout on success.
pub(crate) fn git_stdout(cwd: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn open_lock_file(path: &Path, override_name: &'static str) -> Result<File> {
    if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|err| storage_error("create lock directory", parent, override_name, err))?;
    }

    OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
        .map_err(|err| storage_error("open lock file", path, override_name, err))
}

fn write_temp_file(path: &Path, content: &[u8], scope: MemoryScope) -> Result<NamedTempFile> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let override_name = scope.directory_override();
    fs::create_dir_all(parent)
        .map_err(|err| storage_error("create directory", parent, override_name, err))?;

    // Keep only the error kind so the full path cannot bypass home redaction.
    let mut temp = NamedTempFile::new_in(parent).map_err(|err| {
        let source = io::Error::from(err.kind());
        storage_error("create temporary file for", path, override_name, source)
    })?;
    temp.as_file_mut()
        .write_all(content)
        .map_err(|err| storage_error("write temporary file for", path, override_name, err))?;
    temp.as_file()
        .sync_all()
        .map_err(|err| storage_error("sync temporary file for", path, override_name, err))?;
    Ok(temp)
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn atomic_write_creates_parents_and_overwrites_existing_file() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("nested").join("note.md");

        atomic_write(&path, b"first", MemoryScope::Project).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "first");

        atomic_write(&path, b"second", MemoryScope::Project).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "second");
    }

    #[test]
    fn atomic_create_new_creates_file_and_rejects_existing_without_overwriting() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("memories").join("entry.md");

        atomic_create_new(&path, b"original", "entry", MemoryScope::Project).unwrap();
        let duplicate = atomic_create_new(&path, b"replacement", "entry", MemoryScope::Project);

        assert!(matches!(duplicate, Err(Error::AlreadyExists(slug)) if slug == "entry"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "original");
    }

    #[cfg(unix)]
    #[test]
    fn list_markdown_files_follows_file_symlinks_and_skips_dangling_links() {
        let temp = TempDir::new().unwrap();
        let target = temp.path().join("external.md");
        fs::write(&target, b"hello").unwrap();
        let paths = StorePaths {
            project: None,
            global_dir: temp.path().to_path_buf(),
            cache_db: temp.path().join("index.sqlite"),
        };
        let dir = paths.memories_dir(MemoryScope::User).unwrap();
        fs::create_dir_all(&dir).unwrap();
        symlink(&target, dir.join("linked.md")).unwrap();
        symlink(temp.path().join("missing.md"), dir.join("dangling.md")).unwrap();

        let entries = list_markdown_files(&paths, MemoryScope::User).unwrap();

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].slug, "linked");
        assert_eq!(entries[0].metadata.len(), 5);
    }
}
