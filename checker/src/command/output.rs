//! Files written for the user

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
    process,
};

/// Replaces `path` in one step, so a reader finds the old or the new content but never a part
pub(super) fn replace(path: &Path, content: &[u8]) -> io::Result<()> {
    // a private Cargo configuration must stay private across an edit
    let mode = match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => metadata.permissions().mode() & 0o777,
        _ => 0o666,
    };

    replace_with_mode(path, content, mode)
}

/// Does the same as [`replace`] for a program that people can start
pub(super) fn replace_executable(path: &Path, content: &[u8]) -> io::Result<()> {
    replace_with_mode(path, content, 0o777)
}

fn replace_with_mode(path: &Path, content: &[u8], mode: u32) -> io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the path names no file"))?;
    let directory = match path.parent() {
        Some(parent) if parent != Path::new("") => parent,
        _ => Path::new("."),
    };
    fs::create_dir_all(directory)?;

    let mut temporary = name.to_owned();
    temporary.push(format!(".{}.tmp", process::id()));
    let temporary = directory.join(temporary);
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&temporary)?;

    let result = fill(file, content).and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        // the first error is the useful one
        let _ = fs::remove_file(&temporary);
    }

    result
}

/// Creates `path` and fails when it already exists
pub(super) fn create(path: &Path, content: &[u8]) -> io::Result<()> {
    let file = OpenOptions::new().write(true).create_new(true).open(path)?;

    let result = fill(file, content);
    if result.is_err() {
        let _ = fs::remove_file(path);
    }

    result
}

/// Removes a file from an earlier run, if there is one
pub(super) fn discard(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn fill(mut file: File, content: &[u8]) -> io::Result<()> {
    file.write_all(content)?;

    file.sync_all()
}
