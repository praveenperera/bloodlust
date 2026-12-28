//! Paths below a Cargo build script's output directory

use std::path::{Component, Path};

use super::{adjacent, fingerprint, profile_dir};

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

/// Only the script's own output directory can move in these directives
pub(super) fn script_output(stdout: &[u8], out: &Path) -> blake3::Hash {
    let mut hash = blake3::Hasher::new();
    for line in stdout.split_inclusive(|b| *b == b'\n') {
        let relative = std::str::from_utf8(line).ok().and_then(|text| {
            let text = text.trim_end_matches(['\r', '\n']);
            let directive = text
                .strip_prefix("cargo::")
                .or_else(|| text.strip_prefix("cargo:"))?;
            let path = directive
                .strip_prefix("rustc-link-search=native=")
                .or_else(|| Some(directive.strip_prefix("rustc-env=")?.split_once('=')?.1))?;
            let suffix = below(path, out)?;
            Some((
                &line[..text.len() - path.len()],
                &line[text.len() - suffix.len()..],
            ))
        });
        if let Some((prefix, rest)) = relative {
            hash.update(&[1])
                .update(&prefix.len().to_le_bytes())
                .update(prefix)
                .update(rest);
        } else {
            hash.update(&[0]).update(line);
        }
    }
    hash.finalize()
}
