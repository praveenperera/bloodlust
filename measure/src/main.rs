//! Runs the overhead study and writes its raw data and summary
//!
//! ```text
//! bloodlust-measure --out <dir> [--quick] [--only runtime|builds]
//! ```
//!
//! `--quick` runs two short pairs of each runtime comparison and no builds. It shows that the
//! harness works, and its numbers mean nothing

mod harness;

use std::{env, ffi::OsString, fs, path::PathBuf};

use color_eyre::eyre::{OptionExt, Result, bail};
use mimalloc::MiMalloc;

use crate::harness::{builds, host::Host, report, runtime};

#[global_allocator]
static HEAP: MiMalloc = MiMalloc;

const USAGE: &str = "usage: bloodlust-measure --out <dir> [--quick] [--only runtime|builds]";

/// Parts of the study that this run covers
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Study {
    Full,
    Quick,
    Runtime,
    Builds,
}

struct Arguments {
    out: PathBuf,
    study: Study,
}

impl Arguments {
    fn parse(arguments: impl IntoIterator<Item = OsString>) -> Result<Self> {
        let mut arguments = arguments.into_iter();
        let mut out = None;
        let mut study = Study::Full;
        while let Some(argument) = arguments.next() {
            let requested = match argument.to_str() {
                Some("--out") if out.is_none() => {
                    out = Some(PathBuf::from(arguments.next().ok_or_eyre(USAGE)?));
                    continue;
                }
                Some("--quick") => Study::Quick,
                Some("--only") => {
                    match arguments.next().as_deref().and_then(|part| part.to_str()) {
                        Some("runtime") => Study::Runtime,
                        Some("builds") => Study::Builds,
                        _ => bail!(USAGE),
                    }
                }
                _ => bail!(USAGE),
            };
            if study != Study::Full {
                bail!(USAGE);
            }
            study = requested;
        }

        Ok(Self {
            out: out.ok_or_eyre(USAGE)?,
            study,
        })
    }
}

fn main() -> Result<()> {
    color_eyre::install()?;
    let Arguments { out, study } = Arguments::parse(env::args_os().skip(1))?;
    fs::create_dir_all(&out)?;

    // a missing pin fails here instead of after the long runtime part
    let host = Host::inspect(study != Study::Quick && study != Study::Runtime)?;
    report::write_json(&out.join("environment.json"), &host.describe()?)?;

    let mut summary = String::new();
    if study != Study::Builds {
        let effort = if study == Study::Quick {
            runtime::Effort::Quick
        } else {
            runtime::Effort::Full
        };
        let results = runtime::run(&host, effort, &out)?;
        report::write_json(&out.join("runtime-summary.json"), &results)?;
        summary.push_str(&report::runtime_tables(&results));
    }
    if matches!(study, Study::Full | Study::Builds) {
        let results = builds::run(&host, &out)?;
        report::write_json(&out.join("builds-summary.json"), &results)?;
        summary.push_str(&report::build_tables(&results));
    }
    if study == Study::Quick {
        summary.insert_str(0, "Quick run, not a measurement\n\n");
    }
    fs::write(out.join("summary.md"), &summary)?;
    println!("{summary}");

    Ok(())
}
