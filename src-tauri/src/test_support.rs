//! Helpers shared by unit tests: one scratch-directory factory instead of one per module.

use std::path::PathBuf;

/// A unique directory that is not removed when the value drops, so a test can reopen it
/// by path (a debounce flush, a reload, an eviction check).
pub fn temporary_directory() -> PathBuf {
    tempfile::tempdir().expect("temp dir").keep()
}
