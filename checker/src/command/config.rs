//! Cargo configuration files in order of precedence for display and wrapper installation

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use toml_edit::DocumentMut;

use super::environment;

pub(super) fn paths(root: &Path) -> impl Iterator<Item = PathBuf> {
    let home = environment::var("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(environment::var("HOME")?).join(".cargo")));
    root.ancestors()
        .map(|path| path.join(".cargo"))
        .chain(home)
        .map(|dir| config(&dir))
}

pub(super) fn config(dir: &Path) -> PathBuf {
    let legacy = dir.join("config");
    if legacy.exists() {
        legacy
    } else {
        dir.join("config.toml")
    }
}

pub(super) fn document(path: &Path) -> io::Result<DocumentMut> {
    match fs::read_to_string(path) {
        Ok(text) => text
            .parse()
            .map_err(|error| io::Error::other(format!("{}: {error}", path.display()))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(DocumentMut::new()),
        Err(error) => Err(error),
    }
}
