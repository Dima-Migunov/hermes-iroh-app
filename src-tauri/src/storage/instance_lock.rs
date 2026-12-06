use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

use fs4::TryLockError;

use crate::errors::AppError;
use crate::storage::atomic_file::prepare_private_dir;

/// Holds the process-wide instance lock for as long as the application runs.
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
    path: PathBuf,
}

impl InstanceLock {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Acquires the single-instance lock before the client key or history is touched.
/// A second instance receives an actionable configuration error instead of racing writes.
pub fn acquire(data_dir: &Path) -> Result<InstanceLock, AppError> {
    prepare_private_dir(data_dir).map_err(|error| {
        AppError::configuration(format!(
            "The application data directory {} could not be created. ({error})",
            data_dir.display()
        ))
    })?;
    let path = data_dir.join("instance.lock");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|error| {
            AppError::configuration(format!(
                "The application instance lock {} could not be opened. ({error})",
                path.display()
            ))
        })?;
    match fs4::FileExt::try_lock(&file) {
        Ok(()) => Ok(InstanceLock { _file: file, path }),
        Err(TryLockError::WouldBlock) => Err(AppError::configuration(format!(
            "Another Hermes Iroh window is already using {}. Close it before starting a second copy.",
            data_dir.display()
        ))),
        Err(TryLockError::Error(error)) => Err(AppError::configuration(format!(
            "The application instance lock {} could not be acquired. ({error})",
            path.display()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary_directory() -> PathBuf {
        tempfile::tempdir().expect("temp dir").keep()
    }

    #[test]
    fn a_second_instance_cannot_take_the_lock() {
        let directory = temporary_directory();
        let first = acquire(&directory).expect("first lock");

        let error = acquire(&directory).expect_err("second instance must fail");
        assert_eq!(error.code, crate::errors::ErrorCode::Configuration);
        assert!(error.message.contains("already using"));

        drop(first);
        let again = acquire(&directory).expect("lock is released");
        assert!(again.path().ends_with("instance.lock"));
    }
}
