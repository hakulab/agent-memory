//! Internal filesystem and hashing utilities.

use std::fmt::Write as _;
use std::fs::{self, Metadata};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

use sha2::{Digest as _, Sha256};
use tempfile::NamedTempFile;

use crate::error::{Error, Result};

/// A Markdown file discovered in a memories directory.
pub(crate) struct MarkdownEntry {
    pub(crate) slug: String,
    pub(crate) path: PathBuf,
    pub(crate) metadata: Metadata,
}

/// Writes `content` to `path` atomically via a sibling temporary file and rename.
pub(crate) fn atomic_write(path: &Path, content: &[u8]) -> Result<()> {
    let temp = write_temp_file(path, content)?;
    temp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

/// Atomically creates `path` with `content`, returning [`Error::AlreadyExists`] if it exists.
pub(crate) fn atomic_create_new(path: &Path, content: &[u8], slug: &str) -> Result<()> {
    let temp = write_temp_file(path, content)?;
    temp.persist_noclobber(path).map_err(|err| {
        if err.error.kind() == io::ErrorKind::AlreadyExists {
            Error::AlreadyExists(slug.to_owned())
        } else {
            Error::Io(err.error)
        }
    })?;
    Ok(())
}

/// Lists all `.md` files directly inside `dir`, returning an empty list when `dir` is missing.
pub(crate) fn list_markdown_files(dir: &Path) -> Result<Vec<MarkdownEntry>> {
    let entries = match fs::read_dir(dir) {
        Ok(iter) => iter,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };

    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err.into()),
        };
        if !file_type.is_file() {
            continue;
        }
        if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
            continue;
        }
        let Some(slug) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let metadata = match entry.metadata() {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err.into()),
        };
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
pub(crate) fn mtime_ns(meta: &Metadata) -> Result<i64> {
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

/// Resolves the Git repository root for `cwd`, falling back to `cwd` outside a Git worktree.
pub(crate) fn resolve_repo_root(cwd: &Path) -> PathBuf {
    git_stdout(cwd, &["rev-parse", "--show-toplevel"])
        .map_or_else(|| cwd.to_path_buf(), PathBuf::from)
}

fn write_temp_file(path: &Path, content: &[u8]) -> Result<NamedTempFile> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(content)?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn atomic_write_creates_parents_and_overwrites_existing_file() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("nested").join("note.md");

        atomic_write(&path, b"first").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "first");

        atomic_write(&path, b"second").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "second");
    }

    #[test]
    fn atomic_create_new_creates_file_and_rejects_existing_without_overwriting() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("memories").join("entry.md");

        atomic_create_new(&path, b"original", "entry").unwrap();
        let duplicate = atomic_create_new(&path, b"replacement", "entry");

        assert!(matches!(duplicate, Err(Error::AlreadyExists(slug)) if slug == "entry"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "original");
    }

    #[test]
    fn mtime_ns_returns_positive_timestamp_for_new_file() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("stamp.txt");
        fs::write(&path, b"ok").unwrap();

        let meta = fs::metadata(&path).unwrap();
        let ns = mtime_ns(&meta).unwrap();

        assert!(ns > 0);
    }
}
