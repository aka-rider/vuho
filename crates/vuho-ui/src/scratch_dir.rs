//! Unique scratch directories for the production build's tests.
//!
//! Not `tempfile` and not `vuho-settings`' `test-util` `new_temp`: both are
//! dev-dependencies, which cargo cannot make optional, so the demo build's
//! tests (`--no-default-features --features demo`), which use neither,
//! would carry them as unused dependencies.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// A fresh, empty directory under the OS temp directory, removed (with
/// everything in it) on drop.
pub(crate) struct ScratchDir(PathBuf);

impl ScratchDir {
    /// Create the directory. `label` names the caller, so a directory left
    /// behind by a killed test run says where it came from.
    ///
    /// # Panics
    ///
    /// When the directory cannot be created — a test cannot run without it.
    pub(crate) fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("vuho-ui-test-{label}-{}-{seq}", std::process::id()));
        std::fs::create_dir_all(&path)
            .unwrap_or_else(|e| panic!("create scratch dir {}: {e}", path.display()));
        Self(path)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            eprintln!("scratch dir {} left behind: {e}", self.0.display());
        }
    }
}
