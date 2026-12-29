//! Compiler integration, the only module tree that may name compiler types
//!
//! The binary loads this file through `#[path]`, so a child module needs an explicit path such as
//! `#[path = "driver/walk.rs"] mod walk;`

#[path = "driver/assembly.rs"]
mod assembly;
#[path = "driver/caller.rs"]
mod caller;
#[path = "driver/charges.rs"]
mod charges;
#[path = "driver/copies.rs"]
mod copies;
#[path = "driver/diagnostics.rs"]
mod diagnostics;
#[path = "driver/duties.rs"]
mod duties;
#[path = "driver/entries.rs"]
mod entries;
#[path = "driver/extract.rs"]
mod extract;
#[path = "driver/guard.rs"]
mod guard;
#[path = "driver/input.rs"]
mod input;
#[path = "driver/marker.rs"]
mod marker;
#[path = "driver/rules.rs"]
mod rules;
#[path = "driver/runtime.rs"]
mod runtime;
#[path = "driver/standard.rs"]
mod standard;
#[path = "driver/visit.rs"]
mod visit;
#[path = "driver/walk.rs"]
mod walk;
#[path = "driver/work.rs"]
mod work;
#[path = "driver/wrapper.rs"]
mod wrapper;

#[cfg(test)]
#[path = "driver/tests.rs"]
mod tests;

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    env,
    fs::OpenOptions,
    io::{self, Write},
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, ExitCode},
};

use bloodlust_checker::{
    command::CheckStatus,
    graph::{self, Graph, GraphError, NodeBody, NodeId},
    policy::{CompilerCommit, DuplicateFeature, FeatureName, FeatureSet, InvalidValue, RootPath},
    report::{
        Assumption, BuildIdentity, CallerOperation, DriverReport, DriverRequest, DriverTask,
        EMIT_MARKERS_ENV, GraphSize, REQUEST_ENV, ReportError, RootReport,
    },
};
use rustc_driver::{Callbacks, Compilation, compiler_entrypoint};
use rustc_interface::interface::{Compiler, Config};
use rustc_middle::ty::TyCtxt;
use rustc_session::EarlyDiagCtxt;
use rustc_session::config::ErrorOutputType;
use rustc_span::{Symbol, def_id::CrateNum};
use serde::Serialize;
use thiserror::Error;

use self::{
    marker::MarkerFailure,
    walk::{ExpansionLimits, Walker},
    wrapper::{Invocation, Unit, WrappedCompiler, WrapperError},
};

/// Requires every artifact of a dependency to come from the pinned compiler
fn from_sysroot(tcx: TyCtxt<'_>, krate: CrateNum) -> bool {
    // an explicit --sysroot must not expand the set of trusted files
    let Ok(lib) = tcx.sess.opts.sysroot.default.join("lib").canonicalize() else {
        return false;
    };
    let mut files = tcx.used_crate_source(krate).paths().peekable();
    files.peek().is_some()
        && files.all(|file| file.canonicalize().is_ok_and(|path| path.starts_with(&lib)))
}

/// Failure that ends the driver with [`CheckStatus::ToolFailure`]
#[derive(Debug, Error)]
enum DriverError {
    #[error(
        "unreviewed sysroot for Rust {0}. Remove --sysroot and use the official rust-std component"
    )]
    Sysroot(&'static str),
    #[error(
        "unreviewed {name} library ({hash}) for Rust {version}. Install the official rust-std component and a matching Bloodlust driver"
    )]
    StandardLibrary {
        name: String,
        version: &'static str,
        hash: String,
    },
    #[error("cannot read automatic check report")]
    Diagnostics(#[source] io::Error),
    #[error(transparent)]
    Wrapper(#[from] WrapperError),
    #[error("cannot start the wrapped compiler")]
    Start(#[source] io::Error),
    #[error("cannot record the runtime library identity")]
    Runtime(#[source] io::Error),
    #[error(transparent)]
    Entries(#[from] entries::EntryError),
    #[error(transparent)]
    Marker(#[from] MarkerFailure),
    #[error("the driver built invalid facts")]
    Facts(#[from] bloodlust_checker::facts::FactsError),
    #[error("the driver built an invalid graph")]
    Graph(#[from] GraphError),
    #[error("invalid compiler control flow")]
    Bounds(#[from] bloodlust_checker::bounds::InputError),
    #[error("the standard library has no type `{0}`")]
    MissingType(&'static str),
    #[error("the compiler reported an invalid feature")]
    Feature(#[from] InvalidValue),
    #[error("the compiler repeated a feature")]
    DuplicateFeature(#[from] DuplicateFeature),
    #[error("the driver is linked to `{linked}`, but Cargo selected commit {selected}")]
    OtherCompiler {
        linked: &'static str,
        selected: CompilerCommit,
    },
    #[error("the driver built an invalid report")]
    Report(#[from] ReportError),
    #[error("cannot create the report `{path}`")]
    CreateReport { path: String, source: io::Error },
    #[error("cannot write the report")]
    WriteReport(#[from] serde_json::Error),
}

/// Runs the driver
pub fn main() -> ExitCode {
    match run() {
        Ok(status) => status,
        Err(error) => fail(&error),
    }
}

fn fail(error: &dyn std::error::Error) -> ExitCode {
    let mut message = format!("error: bloodlust-driver: {error}");
    let mut source = error.source();
    while let Some(cause) = source {
        message.push_str(&format!(": {cause}"));
        source = cause.source();
    }
    eprintln!("{message}");

    ExitCode::from(CheckStatus::ToolFailure.code())
}

fn run() -> Result<ExitCode, DriverError> {
    // SAFETY: the driver has not started the compiler or any other threads
    unsafe { wrapper::restore_library_path()? };
    if env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--bloodlust-diagnostics")
    {
        return diagnostics::run();
    }
    if let Some(status) = entries::requested()? {
        return Ok(status);
    }
    let (invocation, unit) = Invocation::from_process()?;
    let Unit::Target { request, runtime } = unit else {
        return Err(replace(invocation.command()));
    };
    let selected = if let Some(request) = request {
        // SAFETY: the compiler starts later, so this process still has only its first thread
        unsafe {
            marker::request(request.run_id.as_str());
        }
        Some(SelectedUnit {
            request: *request,
            compiler: WrappedCompiler::query(&invocation.rustc)?,
        })
    } else {
        // SAFETY: rustc has not started any threads yet
        unsafe { env::remove_var(EMIT_MARKERS_ENV) };
        None
    };
    let mut callbacks = TargetCallbacks {
        selected,
        runtime,
        failure: None,
    };
    let status = compile(&invocation, &mut callbacks)?;
    if let Some(error) = callbacks.failure {
        return Err(error);
    }
    if status == ExitCode::SUCCESS
        && let Some(candidate) = callbacks.runtime
    {
        candidate.record().map_err(DriverError::Runtime)?;
    }
    Ok(status)
}

fn compile(
    invocation: &Invocation,
    callbacks: &mut (dyn Callbacks + Send),
) -> Result<ExitCode, DriverError> {
    let args = invocation.utf8_args()?;
    let early = EarlyDiagCtxt::new(ErrorOutputType::default());
    rustc_driver::init_rustc_env_logger(&early);
    rustc_driver::install_ice_hook(
        "the bloodlust checker, not the Rust project",
        |_diagnostics| (),
    );
    rustc_driver::install_ctrlc_handler();
    Ok(rustc_driver::catch_with_exit_code(|| {
        compiler_entrypoint(&args, callbacks);
    }))
}

/// Replaces this process with the wrapped compiler, so it only returns on failure
fn replace(mut command: Command) -> DriverError {
    DriverError::Start(command.exec())
}

/// Compilation of the one unit that the request selects
struct SelectedUnit {
    request: DriverRequest,
    compiler: WrappedCompiler,
}

struct TargetCallbacks {
    selected: Option<SelectedUnit>,
    runtime: Option<runtime::Candidate>,
    failure: Option<DriverError>,
}

impl Callbacks for TargetCallbacks {
    fn config(&mut self, config: &mut Config) {
        configure_mir(config);
        if self.selected.is_none() {
            // Cargo can reuse the complete dependency instead
            config.opts.incremental = None;
            return;
        }
        // keys and count witnesses in both reports need the same stable closure paths
        config.opts.unstable_opts.span_free_formats = true;
        // keep rustc's queries inside the verified generation for this unit
        // after_analysis still walks every contract and writes a new report
        config.opts.incremental = config.output_dir.as_ref().map(|dir| dir.join("queries"));
        marker::register(config);
        // only this unit depends on the unique request path. Cargo must always call us again
        config.track_state = Some(Box::new(|session| {
            if let Ok(path) = env::var(REQUEST_ENV) {
                session
                    .file_depinfo
                    .borrow_mut()
                    .insert(Symbol::intern(&path));
            }
        }));
    }

    fn after_analysis<'tcx>(&mut self, compiler: &Compiler, tcx: TyCtxt<'tcx>) -> Compilation {
        // a broken crate has no meaningful graph, and rustc already explains why
        if tcx.dcx().has_errors().is_some() {
            return Compilation::Continue;
        }

        if let Some(candidate) = &mut self.runtime
            && let Compilation::Stop = candidate.after_analysis(compiler, tcx)
        {
            return Compilation::Stop;
        }
        let Some(selected) = &self.selected else {
            return Compilation::Continue;
        };
        match selected.report(tcx) {
            Ok(()) => Compilation::Continue,
            Err(error) => {
                self.failure = Some(error);
                Compilation::Stop
            }
        }
    }
}

impl SelectedUnit {
    fn report(&self, tcx: TyCtxt<'_>) -> Result<(), DriverError> {
        self.compiler.require_linked(tcx.sess.cfg_version)?;
        let build = BuildIdentity {
            run_id: self.request.run_id.clone(),
            package: self.request.package.clone(),
            target: self.request.target.clone(),
            compiler_commit: self.compiler.commit.clone(),
            host: self.request.host.clone(),
            features: observed_features(tcx)?,
            profile: self.request.profile,
        };
        let DriverTask::Check {
            must_finish,
            can_receive_duty,
            program_part,
        } = &self.request.task
        else {
            standard::verify(tcx)?;
            let facts = Walker::new(tcx, ExpansionLimits::FACTS).facts(build)?;
            if let DriverTask::Suggest(filters) = &self.request.task {
                return write_new(&self.request.report_path, &facts.judge(filters)?);
            }
            return write_new(&self.request.report_path, &facts.report);
        };
        let analysis = build_graph(tcx, ExpansionLimits::DEFAULT)?;
        if let Some(part) = program_part {
            write_new(&part.sources_path, &entries::source_files(tcx))?;
        }
        let report = DriverReport::new(
            build,
            analysis.input.reports(&analysis.graph, &analysis.callers)?,
            analysis.assumptions,
            graph_size(&analysis.graph),
            duties::check(tcx, must_finish, *can_receive_duty)?,
        )?;

        write_new(&self.request.report_path, &report)
    }
}

/// Graph of every root in one crate, with the boundaries it relied on
#[derive(Debug)]
struct Analysis {
    input: extract::Input,
    graph: Graph,
    assumptions: BTreeSet<Assumption>,
    callers: Callers,
}

type Callers = BTreeMap<RootPath, BTreeSet<CallerOperation>>;

impl Analysis {
    fn graph_reports(graph: &Graph, callers: &Callers, cold: &HashSet<NodeId>) -> Vec<RootReport> {
        graph::explain(graph, cold)
            .into_iter()
            .map(|report| match callers.get(report.path()) {
                Some(operations) => report.with_caller(operations.clone()),
                None => report,
            })
            .collect()
    }
}

/// Finds every contract in the local crate and walks everything it can reach
fn build_graph(tcx: TyCtxt<'_>, limits: ExpansionLimits) -> Result<Analysis, DriverError> {
    standard::verify(tcx)?;
    let contracts = marker::discover(tcx)?;

    Ok(Walker::new(tcx, limits).walk(contracts)?)
}

fn graph_size(graph: &Graph) -> GraphSize {
    let edges = graph
        .nodes()
        .iter()
        .map(|node| match &node.body {
            NodeBody::Analyzed { edges, .. } => edges.len() as u64,
            NodeBody::Reviewed(_) | NodeBody::Opaque { .. } => 0,
        })
        .sum();

    GraphSize {
        instances: graph.nodes().len() as u64,
        edges,
    }
}

fn observed_features(tcx: TyCtxt<'_>) -> Result<FeatureSet, DriverError> {
    let names = tcx
        .sess
        .config
        .iter()
        .filter(|(name, _)| name.as_str() == "feature")
        .filter_map(|(_, value)| *value)
        .map(|value| value.as_str().parse())
        .collect::<Result<Vec<FeatureName>, _>>()?;

    Ok(FeatureSet::try_from(names)?)
}

/// Creates a result file, refusing to replace the one of another matching unit
fn write_new(path: &Path, content: &impl Serialize) -> Result<(), DriverError> {
    let create_error = |source| DriverError::CreateReport {
        path: path.display().to_string(),
        source,
    };
    let text = serde_json::to_vec_pretty(content)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(create_error)?;

    file.write_all(&text).map_err(create_error)
}

/// Reads an environment variable that must be UTF-8 when present
fn utf8_env(name: &'static str) -> Result<Option<String>, WrapperError> {
    match env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => Err(WrapperError::NotUnicode(name.to_owned())),
    }
}

/// Preserve the bodies and calls needed for analysis without changing language feature gates
fn configure_mir(config: &mut Config) {
    let options = &mut config.opts.unstable_opts;
    options.always_encode_mir = true;
    options.mir_opt_level = Some(0);
    options.inline_mir = Some(false);
}
