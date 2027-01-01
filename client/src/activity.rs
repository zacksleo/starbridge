//! Cross-process CLI and MCP activity. The OS releases a crashed caller's lease.
use std::{fs::File, io::ErrorKind, path::Path, time::SystemTime};

const USE_LOCK: &str = "cli-use.lock";
pub const OWNER: &str = "cli-owner.lock";
pub const STOP: &str = "cli-stop";

pub fn open_lock(root: &Path, name: &str) -> std::io::Result<File> {
    File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(name))
}

// Never infer ownership from stale files or recycled PIDs.
pub fn locked(root: &Path, name: &str) -> anyhow::Result<bool> {
    let file = match File::options().read(true).write(true).open(root.join(name)) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    match file.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

pub struct Lease(File);

impl Lease {
    pub fn acquire(root: &Path) -> anyhow::Result<Self> {
        let file = open_lock(root, USE_LOCK)?;
        // The idle checker can briefly hold the exclusive lock between polls.
        for attempt in 0..=10 {
            match file.try_lock_shared() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if attempt < 10 => {
                    std::thread::sleep(std::time::Duration::from_millis(5))
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    anyhow::bail!("StarBridge 正在停止，请稍后重试")
                }
                Err(std::fs::TryLockError::Error(err)) => return Err(err.into()),
            }
        }
        anyhow::ensure!(
            !locked(root, OWNER)? || !root.join(STOP).exists(),
            "StarBridge 正在停止"
        );
        Ok(Self(file))
    }

    pub fn if_managed(root: &Path) -> anyhow::Result<Option<Self>> {
        if locked(root, OWNER)? {
            Ok(Some(Self::acquire(root)?))
        } else {
            Ok(None)
        }
    }

    /// Hold until shutdown completes to exclude a new CLI/MCP operation.
    pub fn exclusive(root: &Path) -> anyhow::Result<Option<File>> {
        let file = open_lock(root, USE_LOCK)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // Publish completion before releasing the shared lock, even on error.
        let _ = self.0.set_modified(SystemTime::now());
    }
}
