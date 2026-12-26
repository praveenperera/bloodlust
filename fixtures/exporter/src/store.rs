//! Storage behind an export

use std::{
    ffi::OsString,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

/// Destination that shows its content only after a commit
pub trait Store: Sized {
    /// Appends bytes that nobody else can see yet
    fn append(&mut self, bytes: &[u8]) -> io::Result<()>;

    /// Publishes everything, and removes the partial content when that fails
    fn commit(self) -> io::Result<()>;

    /// Removes the partial content
    fn discard(self) -> io::Result<()>;
}

/// File next to its destination, removed again unless it is committed
pub struct PartialFile {
    file: File,
    path: TemporaryPath,
    destination: PathBuf,
}

/// Removes the file on every path without a commit or discard, such as a panic
struct TemporaryPath(PathBuf);

impl PartialFile {
    /// Creates `<destination>.partial`, and refuses to touch one that already exists
    pub(crate) fn create(destination: &Path) -> io::Result<Self> {
        let mut path = OsString::from(destination);
        path.push(".partial");
        let path = PathBuf::from(path);

        Ok(Self {
            file: File::create_new(&path)?,
            path: TemporaryPath(path),
            destination: destination.to_owned(),
        })
    }
}

impl Store for PartialFile {
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.write_all(bytes)
    }

    fn commit(self) -> io::Result<()> {
        self.file.sync_all()?;
        // a failure drops `path`, which removes the partial file
        fs::rename(&self.path.0, &self.destination)
    }

    fn discard(self) -> io::Result<()> {
        fs::remove_file(&self.path.0)
    }
}

impl Drop for TemporaryPath {
    fn drop(&mut self) {
        // commit and discard report their own errors, and leave nothing to remove when they work
        let _ = fs::remove_file(&self.0);
    }
}
