use std::fmt::Write as _;
use std::fs::{self, Metadata, OpenOptions};
use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use sha2::{Digest as _, Sha256};

use crate::error::Result;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Writes `content` to `path` atomically using a sibling temporary file,
/// `sync_all`, and rename.
pub(crate) fn atomic_write(path: &Path, content: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let pid = std::process::id();
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{pid}.{seq}"));

    let write_result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(content)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, path)?;
        Ok(())
    })();

    if let Err(err) = write_result {
        _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }

    Ok(())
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
