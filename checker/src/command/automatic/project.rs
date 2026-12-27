//! Preserve local Cargo configuration and keep the selected target independent of later edits

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use toml_edit::{DocumentMut, Item, Table, value};

use super::{CommandError, Selection, Session, settings};
use crate::{
    command::{CheckStatus, output, read_expectation},
    policy::{PackageName, Target},
};

const STATE: &str = "bloodlust.json";
const WRAPPER: &str = "rustc-workspace-wrapper";

#[derive(Serialize, Deserialize)]
enum Added {
    Config,
    BuildTable,
    WrapperOnly,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Project {
    pub(super) package: PackageName,
    pub(super) target: Target,
    // older projects still need to be removable with disable
    pub(super) source: Option<PathBuf>,
    pub(super) expect: PathBuf,
    wrapper: PathBuf,
    added: Added,
}

pub(in crate::command) fn wrapper_path() -> Option<PathBuf> {
    let path = PathBuf::from(env::args_os().next()?);
    if path.parent()?.file_name()? != ".cargo"
        || !path.file_name()?.to_str()?.starts_with("bloodlust-")
    {
        return None;
    }
    Some(path)
}

fn config(dir: &Path) -> PathBuf {
    let legacy = dir.join("config");
    if legacy.exists() {
        legacy
    } else {
        dir.join("config.toml")
    }
}

fn document(path: &Path) -> io::Result<DocumentMut> {
    match fs::read_to_string(path) {
        Ok(text) => text
            .parse()
            .map_err(|error| io::Error::other(format!("{}: {error}", path.display()))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(DocumentMut::new()),
        Err(error) => Err(error),
    }
}

fn conflicts(root: &Path) -> io::Result<()> {
    let home = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(".cargo")));
    for dir in root.ancestors().map(|path| path.join(".cargo")).chain(home) {
        let path = config(&dir);
        let doc = document(&path)?;
        if doc.contains_key("include") {
            return Err(io::Error::other(format!(
                "cannot verify wrappers in Cargo includes at {}",
                path.display()
            )));
        }
        for key in ["rustc-wrapper", WRAPPER] {
            if doc.get("build").and_then(|build| build.get(key)).is_some() {
                return Err(io::Error::other(format!(
                    "wrapper conflict in {}. Remove build.{key} or use cargo bloodlust check",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

impl Project {
    pub(super) fn load() -> io::Result<(PathBuf, Self)> {
        let wrapper =
            wrapper_path().ok_or_else(|| io::Error::other("expected a project wrapper"))?;
        let root = wrapper
            .ancestors()
            .nth(2)
            .ok_or_else(|| io::Error::other("missing project root"))?;
        let project: Self = serde_json::from_slice(&fs::read(wrapper.with_file_name(STATE))?)?;
        if project.wrapper != wrapper {
            return Err(io::Error::other(
                "the project wrapper changed. Run cargo bloodlust enable again",
            ));
        }
        Ok((root.to_owned(), project))
    }
}

pub(in crate::command) fn enable(expect: PathBuf) -> Result<CheckStatus, CommandError> {
    let root = env::current_dir().map_err(settings)?;
    let dir = root.join(".cargo");
    let path = config(&dir);
    if path.is_symlink() {
        return Err(settings(
            "the project Cargo configuration is a symlink. Use cargo bloodlust check",
        ));
    }
    let state = dir.join(STATE);
    if state.try_exists().map_err(settings)? {
        return Err(settings(
            "existing .cargo/bloodlust.json. Run cargo bloodlust disable first",
        ));
    }
    conflicts(&root).map_err(settings)?;
    let reviewed = read_expectation(&expect)?;
    let selection = Selection::automatic(&root, &reviewed);
    let session = Session::open_for(&selection, None)?;
    super::require_same(
        "target",
        super::describe_target(reviewed.target()),
        super::describe_target(&session.unit.target),
    )?;
    let mut doc = document(&path).map_err(settings)?;
    fs::create_dir_all(&dir).map_err(settings)?;
    // Cargo keys workspace artifacts on the wrapper path, including the first run after re-enabling
    let wrapper = dir.join(format!("bloodlust-{}", session.run.id()));
    let project = Project {
        package: reviewed.package().clone(),
        target: reviewed.target().clone(),
        source: Some(session.unit.cargo_target.src_path.as_std_path().to_owned()),
        expect,
        wrapper,
        added: if !path.exists() {
            Added::Config
        } else if doc.contains_key("build") {
            Added::WrapperOnly
        } else {
            Added::BuildTable
        },
    };
    if !matches!(project.added, Added::WrapperOnly) {
        doc["build"] = Item::Table(Table::new());
    }
    let build = doc["build"]
        .as_table_like_mut()
        .ok_or_else(|| settings("expected [build] in Cargo configuration"))?;
    build.insert(
        WRAPPER,
        value(
            project
                .wrapper
                .to_str()
                .ok_or_else(|| settings("the command path must be UTF-8"))?,
        ),
    );
    output::create(
        &state,
        &serde_json::to_vec_pretty(&project).map_err(settings)?,
    )
    .map_err(settings)?;
    if let Err(error) =
        std::os::unix::fs::symlink(env::current_exe().map_err(settings)?, &project.wrapper)
    {
        let _ = fs::remove_file(&state);
        return Err(settings(error));
    }
    if let Err(error) = output::replace(&path, doc.to_string().as_bytes()) {
        let _ = fs::remove_file(&project.wrapper);
        let _ = fs::remove_file(&state);
        return Err(settings(error));
    }
    eprintln!(
        "Enabled cargo check for {} using {}. Set build.{WRAPPER} in {} to the new link {} and wrote {}",
        project.package,
        project.expect.display(),
        path.display(),
        project.wrapper.display(),
        state.display()
    );
    eprintln!(
        "With --all-targets, dev-dependencies can add features. If they differ, set rust-analyzer.check.allTargets to false or use cargo bloodlust check."
    );
    Ok(CheckStatus::Pass)
}

pub(in crate::command) fn disable() -> Result<CheckStatus, CommandError> {
    let dir = Path::new(".cargo");
    let path = config(dir);
    if path.is_symlink() {
        return Err(settings(
            "restore the project Cargo configuration before disabling Bloodlust",
        ));
    }
    let state = dir.join(STATE);
    let project: Project =
        serde_json::from_slice(&fs::read(&state).map_err(settings)?).map_err(settings)?;
    let mut doc = document(&path).map_err(settings)?;
    if let Some(build) = doc.get_mut("build")
        .and_then(Item::as_table_like_mut)
        && build.get(WRAPPER).and_then(Item::as_str).map(Path::new) == Some(&project.wrapper)
    {
        build.remove(WRAPPER);
        if !matches!(project.added, Added::WrapperOnly) && build.is_empty() {
            doc.remove("build");
        }
        let text = doc.to_string();
        if matches!(project.added, Added::Config) && text.trim().is_empty() {
            fs::remove_file(&path).map_err(settings)?;
        } else {
            output::replace(&path, text.as_bytes()).map_err(settings)?;
        }
        eprintln!("Removed build.{WRAPPER} from {}", path.display());
    }
    if project.wrapper.parent() == Some(env::current_dir().map_err(settings)?.join(dir).as_path())
        && project
            .wrapper
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("bloodlust-"))
        && project.wrapper.is_symlink()
    {
        fs::remove_file(&project.wrapper).map_err(settings)?;
        eprintln!("Removed the link {}", project.wrapper.display());
    }
    fs::remove_file(&state).map_err(settings)?;
    eprintln!("Disabled Bloodlust. Removed {}", state.display());
    Ok(CheckStatus::Pass)
}
