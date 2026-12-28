//! Paths below a Cargo build script's output directory

use std::{
    collections::BTreeSet,
    ffi::OsString,
    path::{Component, Path},
};

use super::{ScriptOwner, adjacent, fingerprint, profile_dir};

/// A candidate match until the dependency walk verifies the two script runs
#[derive(Debug)]
pub(super) struct Search<'a> {
    package: &'a str,
    script: u64,
    suffix: &'a str,
}

impl<'a> Search<'a> {
    fn parse(path: &'a str, output: &Path) -> Option<Self> {
        let build = profile_dir(output).ok()?.join("build");
        let relative = path.strip_prefix(build.to_str()?)?.strip_prefix('/')?;
        let (package, rest) = relative.split_once('/')?;
        let (unit, _) = rest.split_once('/')?;
        if matches!(package, "" | "." | "..")
            || unit.len() != 16
            || !unit.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        let out = build.join(package).join(unit).join("out");
        let suffix = below(path, &out)?;
        let script = fingerprint(&adjacent(&out).ok()?).ok()?;
        Some(Self {
            package,
            script,
            suffix,
        })
    }

    pub(super) fn pair(
        outer: &'a str,
        inner: &'a str,
        outer_output: &Path,
        inner_output: &Path,
    ) -> Option<(u64, u64)> {
        let left = Self::parse(outer, outer_output)?;
        let right = Self::parse(inner, inner_output)?;
        (left.package == right.package && left.suffix == right.suffix)
            .then_some((left.script, right.script))
    }
}

// compare the suffix verbatim, and never let a path leave the script directory
fn below<'a>(path: &'a str, out: &Path) -> Option<&'a str> {
    let suffix = path.strip_prefix(out.to_str()?)?;
    (suffix.is_empty()
        || (suffix.starts_with('/')
            && !Path::new(suffix)
                .components()
                .any(|part| part == Component::ParentDir)))
    .then_some(suffix)
}

pub(super) struct ScriptOutput {
    pub(super) digest: blake3::Hash,
    pub(super) names: BTreeSet<OsString>,
}

/// The selected compilation checks values it reads separately. Keep each
/// directive's name and position in the output of a timestamped package
pub(super) fn script_output(stdout: &[u8], out: &Path, owner: ScriptOwner) -> ScriptOutput {
    let mut hash = blake3::Hasher::new();
    let mut names = BTreeSet::new();
    for line in stdout.split_inclusive(|b| *b == b'\n') {
        let field = std::str::from_utf8(line).ok().and_then(|text| {
            // Cargo trims UTF-8 lines and ignores other output
            let text = text.trim_end();
            let trimmed = text.trim_start();
            let directive = trimmed
                .strip_prefix("cargo::")
                .or_else(|| trimmed.strip_prefix("cargo:"))?;
            let (tag, value, suffix) = if let Some(setting) = directive.strip_prefix("rustc-env=") {
                let (name, value) = setting.split_once('=')?;
                // Cargo never exports this directive, even when it only issues a warning
                if owner == ScriptOwner::Selected && name != "RUSTC_BOOTSTRAP" {
                    names.insert(OsString::from(name));
                    (2, value, "")
                } else {
                    (1, value, below(value, out)?)
                }
            } else {
                let value = directive.strip_prefix("rustc-link-search=native=")?;
                (1, value, below(value, out)?)
            };
            Some((
                tag,
                &line[..text.len() - value.len()],
                &line[text.len() - suffix.len()..],
            ))
        });
        if let Some((tag, prefix, rest)) = field {
            hash.update(&[tag])
                .update(&prefix.len().to_le_bytes())
                .update(prefix)
                .update(rest);
        } else {
            hash.update(&[0]).update(line);
        }
    }
    ScriptOutput {
        digest: hash.finalize(),
        names,
    }
}
