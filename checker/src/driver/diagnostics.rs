//! Report findings through the ordinary Cargo compilation and keep the next check live

use std::{env, fs, io, process::ExitCode};

use bloodlust_checker::{
    command::{DISPLAY_PLACES, describe_loss, hash_seed_help},
    graph::{SourceLocation, UNREVIEWED_VARIATION, UNREVIEWED_WAIT, UnknownDimension},
    quantities::{Count, Quantities},
    report::{DiagnosticCode, DriverReport, Evidence, RootReport, Violation},
    work::Coverage,
};
use rustc_driver::{Callbacks, Compilation};
use rustc_interface::interface::{Compiler, Config};
use rustc_middle::ty::TyCtxt;
use rustc_span::{BytePos, Span, Symbol};

use super::{DriverError, compile, observed_features, wrapper::Invocation};

pub(super) fn run() -> Result<ExitCode, DriverError> {
    let mut args = env::args_os().skip(2);
    let missing = || DriverError::Diagnostics(io::Error::other("missing report or compiler"));
    let path = args
        .next()
        .and_then(|path| path.into_string().ok())
        .ok_or_else(missing)?;
    let invocation = Invocation {
        rustc: args.next().ok_or_else(missing)?,
        args: args.collect(),
    };
    let report = serde_json::from_slice(&fs::read(&path).map_err(DriverError::Diagnostics)?)
        .map_err(|error| DriverError::Diagnostics(error.into()))?;
    compile(&invocation, &mut Diagnostics { path, report })
}

struct Diagnostics {
    path: String,
    report: DriverReport,
}

impl Callbacks for Diagnostics {
    fn config(&mut self, config: &mut Config) {
        let path = self.path.clone();
        // the report is removed when the wrapper exits. Cargo must re-enter even on a warm pass
        config.track_state = Some(Box::new(move |session| {
            session
                .file_depinfo
                .borrow_mut()
                .insert(Symbol::intern(&path));
        }));
    }

    fn after_analysis<'tcx>(&mut self, _: &Compiler, tcx: TyCtxt<'tcx>) -> Compilation {
        if let Err(error) = super::standard::verify(tcx) {
            tcx.dcx().err(error.to_string());
            return Compilation::Stop;
        }
        if observed_features(tcx).as_ref().ok() != Some(&self.report.build().features) {
            tcx.dcx().err(
                "Bloodlust: cargo check selected different features from the expectation file",
            );
            return Compilation::Stop;
        }
        for root in self.report.roots() {
            // a checker-only clause can be the sole reason an automatic check failed
            let evidence = root.bounds();
            let failures = evidence.findings(root.declared());
            let emit = |code: DiagnosticCode, reason: &str, site: Option<&SourceLocation>| {
                let message = format!("Bloodlust {}: {} {reason}", code.as_str(), root.path());
                if let Some(span) = site.and_then(|s| position(tcx, s)) {
                    tcx.dcx().span_err(span, message);
                } else {
                    tcx.dcx().err(message);
                }
            };
            let counts = match evidence {
                Quantities::Checked { prefixes, .. } => Some(prefixes),
                Quantities::Unchecked {} => None,
            };
            for (failure, count, repeated, unproven) in [
                (
                    failures.requests,
                    counts.map(|counts| &counts.allocations),
                    "can repeat a heap request without a limit",
                    "cannot prove the heap request limit",
                ),
                (
                    failures.copies,
                    counts.map(|counts| &counts.copies),
                    "can repeat a copy without a limit",
                    "cannot prove the logical copy limit",
                ),
            ] {
                let Some(code) = failure else { continue };
                match count {
                    // the places below show every operation, only the loop is missing there
                    Some(Count::Repeated { cycle, .. }) => {
                        let site = cycle.iter().find_map(|point| point.site.as_ref());
                        emit(code, repeated, site);
                    }
                    Some(Count::Finite { .. } | Count::Overflow {}) => {}
                    Some(Count::Unknown { at, .. }) => emit(code, unproven, at.site.as_ref()),
                    None => emit(code, unproven, None),
                }
            }
            let work = match evidence {
                Quantities::Checked { steps, .. } => steps.as_deref(),
                Quantities::Unchecked {} => None,
            };
            if let Some(code) = failures.steps {
                let problem = "cannot prove a successful charge on every cycle";
                match work.map(|work| &work.coverage) {
                    Some(Coverage::Unticked { places, .. }) => {
                        emit_places(tcx, root, code, problem, places)
                    }
                    Some(Coverage::Unknown { at, .. }) => emit(code, problem, at.site.as_ref()),
                    _ => emit(code, problem, None),
                }
            }
            let limits = root.limit_places();
            for (code, problem, places) in [
                (
                    DiagnosticCode::RequestLimit,
                    "cannot prove the heap request limit",
                    &limits.requests,
                ),
                (
                    DiagnosticCode::CopyLimit,
                    "cannot prove the logical copy limit",
                    &limits.copies,
                ),
                (
                    DiagnosticCode::FreshBudget,
                    "creates a new step budget",
                    &limits.budgets,
                ),
            ] {
                if let Some(places) = places {
                    emit_places(tcx, root, code, problem, places);
                }
            }
            for finding in root.findings() {
                let problem = match finding.violation() {
                    Violation::ForbiddenService { service } => {
                        format!("can use undeclared service `{service}`")
                    }
                    Violation::PotentialAllocation {} => {
                        "can allocate with a limit of zero".to_owned()
                    }
                    Violation::PotentialWait {} => {
                        "can wait for a lock, a thread, a timer or I/O".to_owned()
                    }
                    Violation::PotentialVariation {} => {
                        "can reach a listed source of variation".to_owned()
                    }
                    Violation::Unknown { unknown } if unknown == UNREVIEWED_WAIT => {
                        "uses an operation without a review of its waits".to_owned()
                    }
                    Violation::Unknown { unknown } if unknown == UNREVIEWED_VARIATION => {
                        "uses an operation without a review of its variation".to_owned()
                    }
                    Violation::Unknown { unknown }
                        if unknown.dimension == UnknownDimension::Variation =>
                    {
                        format!(
                            "can reach a source of variation that cannot be ruled out ({:?})",
                            unknown.reason
                        )
                    }
                    Violation::Unknown { unknown } => {
                        format!("cannot be verified ({:?})", unknown.reason)
                    }
                };
                let code = finding.violation().code();
                emit_places(tcx, root, code, &problem, finding.evidence());
            }
        }
        if let Some(result) = self.report.obligations() {
            for lost in result.findings() {
                let loss = describe_loss(lost);
                let message = format!(
                    "Bloodlust {}: {} {}. {}",
                    lost.reason.code().as_str(),
                    lost.function,
                    loss.problem,
                    loss.advice
                );
                match lost.site.as_ref().and_then(|site| position(tcx, site)) {
                    Some(span) => tcx.dcx().span_err(span, message),
                    None => tcx.dcx().err(message),
                };
            }
        }
        Compilation::Continue
    }
}

/// Reports each place on its own line, so that an editor can mark all of them
fn emit_places(
    tcx: TyCtxt<'_>,
    root: &RootReport,
    code: DiagnosticCode,
    problem: &str,
    evidence: &Evidence,
) {
    let total = evidence.sources().get();
    let places = evidence.witnesses().iter().take(DISPLAY_PLACES);
    let omitted = total - places.len() as u64;
    for (index, witness) in places.enumerate() {
        let (call, site) = witness.at_place();
        let mut message = format!(
            "Bloodlust {}: {} {problem} via {call}",
            code.as_str(),
            root.path()
        );
        if call != witness.operation {
            message.push_str(&format!(" ({})", witness.operation));
        }
        if total > 1 {
            message.push_str(&format!(", place {} of {total}", index + 1));
        }
        if index == 0 && omitted > 0 {
            message.push_str(&format!(" ({omitted} omitted, use `cargo bloodlust check` with `--json <path>` for all places)"));
        }
        if let Some(help) = hash_seed_help(witness) {
            message.push_str(&format!(". {help}"));
        }
        // generated code may only have a location for the call leading to it
        let span = site
            .into_iter()
            .chain(
                witness.steps[..witness.place]
                    .iter()
                    .rev()
                    .filter_map(|step| step.site.as_ref()),
            )
            .find_map(|site| position(tcx, site));
        if let Some(span) = span {
            tcx.dcx().span_err(span, message);
        } else {
            tcx.dcx().err(message);
        }
    }
}

/// Translate the witness's one-based character column back to rustc's UTF-8 byte offset
fn position(tcx: TyCtxt<'_>, site: &SourceLocation) -> Option<Span> {
    let map = tcx.sess.source_map();
    let files = map.files();
    let file = files.iter().find(|file| {
        !file.is_imported() && file.name.prefer_local_unconditionally().to_string() == site.file
    })?;
    let line = site.line.get() as usize - 1;
    let text = file.get_line(line)?;
    let (offset, ch) = text.char_indices().nth(site.column.get() as usize - 1)?;
    let start = file.line_bounds(line).start + BytePos(u32::try_from(offset).ok()?);
    Some(Span::with_root_ctxt(
        start,
        start + BytePos(ch.len_utf8() as u32),
    ))
}
