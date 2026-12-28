//! Concurrency guards for workspace file access.
//!
//! The desktop client supports several conversations running at the same time
//! against the same project, each with its own agent turn. Three layers keep
//! those concurrent edits from clobbering each other:
//!
//! 1. [`atomic_write`] — write a sibling temp file with a unique name, fsync it
//!    and `rename` it over the target. A reader never sees a half-written file
//!    and two writers can never interleave inside one file.
//! 2. [`lock_path`] — serialise writers of the same path: a sharded in-process
//!    `Mutex` plus an advisory `flock` on Unix, so a second process (or a
//!    second conversation in this one) waits instead of racing.
//! 3. [`FileStamp`] — content fingerprint used for optimistic concurrency
//!    (CAS): a reader records the stamp it saw, and a writer refuses to apply a
//!    change when the file on disk no longer matches that stamp.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Fingerprint of a file's content: byte length + 64-bit FNV-1a hash.
///
/// Used for optimistic concurrency (detecting that a file changed since the
/// model last read it), not for security.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    pub len: u64,
    pub hash: u64,
}

impl FileStamp {
    pub fn of(content: &str) -> Self {
        Self::of_bytes(content.as_bytes())
    }

    pub fn of_bytes(bytes: &[u8]) -> Self {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Self {
            len: bytes.len() as u64,
            hash,
        }
    }
}

// ---------------------------------------------------------------------------
// Per-path serialisation
// ---------------------------------------------------------------------------

/// Number of lock shards. Paths hash onto a shard, so two different paths may
/// share a lock (harmless: they just serialise), but the same path always maps
/// to the same one.
const LOCK_SHARDS: usize = 64;

fn shard_for(path: &Path) -> &'static Mutex<()> {
    static SHARDS: OnceLock<Vec<Mutex<()>>> = OnceLock::new();
    let shards = SHARDS.get_or_init(|| (0..LOCK_SHARDS).map(|_| Mutex::new(())).collect());
    let hash = FileStamp::of_bytes(path.to_string_lossy().as_bytes()).hash;
    &shards[(hash % LOCK_SHARDS as u64) as usize]
}

/// Held for as long as the writer needs exclusive access to one path. Dropping
/// it releases the in-process mutex and closes the advisory lock file.
pub struct PathLock {
    _in_process: MutexGuard<'static, ()>,
    #[cfg(unix)]
    _file: Option<std::fs::File>,
}

/// Take the exclusive lock for `path` (in-process + cross-process on Unix).
///
/// Callers must not nest two locks for the same path: the sharded mutex is not
/// re-entrant and a second acquisition would deadlock.
pub fn lock_path(path: &Path) -> PathLock {
    let key = absolute(path);
    let in_process = shard_for(&key)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    #[cfg(unix)]
    let _file = acquire_flock(&key);
    PathLock {
        _in_process: in_process,
        #[cfg(unix)]
        _file,
    }
}

/// Best-effort absolute key for a path: canonicalise the file itself, else its
/// parent directory (the file may not exist yet).
pub(crate) fn absolute(path: &Path) -> PathBuf {
    if let Ok(canon) = path.canonicalize() {
        return canon;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        if let Ok(canon) = parent.canonicalize() {
            return canon.join(name);
        }
    }
    path.to_path_buf()
}

/// Advisory `flock` on a lock file in the system temp dir (kept out of the
/// workspace so no `.lock` clutter is left behind). Returns `None` when the
/// lock could not be taken — the in-process mutex still applies.
#[cfg(unix)]
fn acquire_flock(path: &Path) -> Option<std::fs::File> {
    use std::os::unix::io::AsRawFd;

    let key = FileStamp::of_bytes(path.to_string_lossy().as_bytes()).hash;
    let dir = std::env::temp_dir().join("aiapp-file-locks");
    std::fs::create_dir_all(&dir).ok()?;
    let lock_file = dir.join(format!("{key:016x}.lock"));
    let file = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_file)
        .ok()?;
    // Blocking exclusive lock: a competing writer waits, then re-reads the file.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
    if rc == 0 {
        Some(file)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Atomic writes
// ---------------------------------------------------------------------------

/// Write `bytes` to `path` through a uniquely named sibling temp file + rename.
///
/// The unique temp name (`<file>.<pid>.<seq>.<nanos>.tmp`) is what makes two
/// concurrent writers safe: they never share the same scratch file.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    atomic_write_with(path, |tmp| std::fs::write(tmp, bytes))
}

/// Same as [`atomic_write`] but the caller streams the content into the temp
/// file itself (used for the >10MB conversation store).
pub fn atomic_write_with(
    path: &Path,
    write: impl FnOnce(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = unique_temp(path);
    let result = (|| {
        write(&tmp)?;
        // Flush to disk before the rename so a crash cannot leave the target
        // pointing at a zero-length file.
        if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&tmp) {
            let _ = file.sync_all();
        }
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// A temp path next to `path` that no other writer (in this process or another)
/// can pick.
fn unique_temp(path: &Path) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or_default();
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(format!(".{}.{}.{}.tmp", std::process::id(), seq, nanos));
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-fsguard-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn stamp_changes_when_content_changes() {
        let a = FileStamp::of("hello");
        let b = FileStamp::of("hellO");
        assert_ne!(a, b);
        assert_eq!(a.len, 5);
        assert_eq!(a, FileStamp::of("hello"));
    }

    #[test]
    fn atomic_write_replaces_content_and_leaves_no_temp_files() {
        let dir = temp_dir("atomic");
        let target = dir.join("nested/a.txt");
        atomic_write(&target, b"one").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "one");
        atomic_write(&target, b"two").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "two");

        let leftovers: Vec<_> = std::fs::read_dir(dir.join("nested"))
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unique_temp_names_do_not_collide() {
        let path = Path::new("/tmp/example.txt");
        let a = unique_temp(path);
        let b = unique_temp(path);
        assert_ne!(a, b);
        assert!(a.to_string_lossy().ends_with(".tmp"));
    }

    #[test]
    fn lock_path_serialises_two_threads() {
        let dir = temp_dir("lock");
        let target = dir.join("f.txt");
        let counter = std::sync::Arc::new(AtomicU64::new(0));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let target = target.clone();
            let counter = counter.clone();
            handles.push(std::thread::spawn(move || {
                for _ in 0..50 {
                    let _guard = lock_path(&target);
                    let value = counter.load(Ordering::Relaxed);
                    std::thread::yield_now();
                    counter.store(value + 1, Ordering::Relaxed);
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(counter.load(Ordering::Relaxed), 200);
        let _ = std::fs::remove_dir_all(dir);
    }
}
