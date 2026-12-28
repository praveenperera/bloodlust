//! Private directory of one run

use std::{
    fs::{self, DirBuilder},
    hash::{BuildHasher, RandomState},
    io,
    os::unix::fs::DirBuilderExt,
    path::{self, PathBuf},
    process,
    time::SystemTime,
};

use thiserror::Error;

use super::environment::CargoEnvironment;
use crate::policy::{InvalidValue, RunId};

/// Run directory that could not be created
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum RunDirectoryError {
    /// The generated run ID is malformed
    #[error("cannot name this run")]
    RunId(#[from] InvalidValue),
    /// The directory could not be created
    #[error("cannot create the run directory `{}`", path.display())]
    Create {
        /// Directory that was requested
        path: PathBuf,
        /// Cause
        source: io::Error,
    },
}

/// Directory that did not exist before this run and is removed after it
#[derive(Debug)]
pub(super) struct RunDirectory {
    id: RunId,
    root: PathBuf,
}

impl RunDirectory {
    pub(super) fn create(environment: &CargoEnvironment) -> Result<Self, RunDirectoryError> {
        // the hasher is seeded by the operating system, and time and process ID help people
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        let random = RandomState::new().hash_one(now);
        let id = format!("{:x}-{:x}-{random:016x}", now.as_secs(), process::id());
        let id = RunId::try_from(id)?;

        let temp = environment
            .var("TMPDIR")
            .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
        let root = temp.join(format!("bloodlust-{id}"));
        let create = |source| RunDirectoryError::Create {
            path: root.clone(),
            source,
        };
        let root = path::absolute(&root).map_err(create)?;
        // creating only the last component fails when it already exists
        DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .map_err(create)?;

        Ok(Self { id, root })
    }

    pub(super) const fn id(&self) -> &RunId {
        &self.id
    }

    /// File that the driver of every selected target reads
    ///
    /// Each compiled target depends on it, so Cargo has to build the target again once it is gone
    pub(super) fn request(&self) -> PathBuf {
        self.path("request.json")
    }

    /// Answer of `cargo metadata`, which is part of the key of a cached build
    pub(super) fn metadata(&self) -> PathBuf {
        self.path("metadata.json")
    }

    pub(super) fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
}

impl Drop for RunDirectory {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.root) {
            let root = self.root.display();
            super::print_error(&format!("warning: cannot remove `{root}`: {error}\n"));
        }
    }
}
