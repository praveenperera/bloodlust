//! Compiler integration, the only module tree that may name compiler types
//!
//! The binary loads this file through `#[path]`, so a child module needs an explicit path such as
//! `#[path = "driver/walk.rs"] mod walk;`

#[path = "driver/marker.rs"]
mod marker;
#[path = "driver/rules.rs"]
mod rules;
#[path = "driver/runtime.rs"]
mod runtime;
#[path = "driver/visit.rs"]
mod visit;
#[path = "driver/walk.rs"]
mod walk;
#[path = "driver/wrapper.rs"]
mod wrapper;

#[cfg(test)]
#[path = "driver/tests.rs"]
mod tests;

use std::{
    collections::BTreeSet,
    env,
    fs::OpenOptions,
    io::{self, Write},
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, ExitCode},
};

use bloodlust_checker::{
    command::CheckStatus,
    graph::{self, Graph, GraphError, NodeBody},
    policy::{CompilerCommit, DuplicateFeature, FeatureName, FeatureSet, InvalidValue},
    report::{
        Assumption, BuildIdentity, DriverReport, DriverRequest, EMIT_MARKERS_ENV, GraphSize,
        REQUEST_ENV, ReportError,
    },
};
use rustc_driver::{Callbacks, Compilation};
use rustc_interface::interface::{Compiler, Config};
use rustc_middle::ty::TyCtxt;
use rustc_session::EarlyDiagCtxt;
use rustc_session::config::ErrorOutputType;
use rustc_span::{Symbol, def_id::CrateNum};
use thiserror::Error;

use self::{
    marker::MarkerFailure,
    walk::{ExpansionLimits, Walker},
    wrapper::{Invocation, TARGET_FLAGS, Unit, WrappedCompiler, WrapperError},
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
    #[error(transparent)]
    Wrapper(#[from] WrapperError),
    #[error("cannot start the wrapped compiler")]
    Start(#[source] io::Error),
    #[error("cannot record the runtime library identity")]
    Runtime(#[source] io::Error),
    #[error(transparent)]
    Marker(#[from] MarkerFailure),
    #[error("the driver built an invalid graph")]
    Graph(#[from] GraphError),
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
    let (invocation, unit) = Invocation::from_process()?;
    let Unit::Target { request, runtime } = unit else {
        return Err(replace(invocation.command(&[])));
    };
    let selected = if let Some(request) = request {
        // SAFETY: the compiler starts later, so this process still has only its first thread
        unsafe {
            env::set_var(EMIT_MARKERS_ENV, "1");
            env::set_var("BLOODLUST_MARKER_TOOL", marker::namespace(&request.run_id));
        }
        Some(SelectedUnit {
            request: *request,
            compiler: WrappedCompiler::query(&invocation.rustc)?,
        })
    } else if runtime.is_some() {
        // SAFETY: rustc has not started any threads yet
        unsafe { env::remove_var(EMIT_MARKERS_ENV) };
        None
    } else {
        return Err(replace(invocation.command(&TARGET_FLAGS)));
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
    let mut args = invocation.utf8_args()?;
    args.extend(TARGET_FLAGS.map(str::to_owned));
    let early = EarlyDiagCtxt::new(ErrorOutputType::default());
    rustc_driver::init_rustc_env_logger(&early);
    rustc_driver::install_ice_hook(
        "the bloodlust checker, not the Rust project",
        |_diagnostics| (),
    );
    rustc_driver::install_ctrlc_handler();
    Ok(rustc_driver::catch_with_exit_code(|| {
        rustc_driver::compiler_entrypoint(&args, callbacks);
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
        if self.selected.is_none() {
            return;
        }
        marker::register(config);
        // only this unit depends on the unique request path. Cargo must always call us again
        config.track_state = Some(Box::new(|session| {
            let key = REQUEST_ENV;
            session.env_depinfo.borrow_mut().insert((
                Symbol::intern(key),
                env::var(key).ok().as_deref().map(Symbol::intern),
            ));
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
        let analysis = build_graph(tcx, ExpansionLimits::DEFAULT)?;
        let build = BuildIdentity {
            run_id: self.request.run_id.clone(),
            package: self.request.package.clone(),
            target: self.request.target.clone(),
            compiler_commit: self.compiler.commit.clone(),
            host: self.request.host.clone(),
            features: observed_features(tcx)?,
            profile: self.request.profile,
        };
        let report = DriverReport::new(
            build,
            graph::analyze(&analysis.graph),
            analysis.assumptions,
            graph_size(&analysis.graph),
        )?;

        write_report(&self.request.report_path, &report)
    }
}

/// Graph of every root in one crate, with the boundaries it relied on
#[derive(Debug)]
struct Analysis {
    graph: Graph,
    assumptions: BTreeSet<Assumption>,
}

/// Finds every contract in the local crate and walks everything it can reach
fn build_graph(tcx: TyCtxt<'_>, limits: ExpansionLimits) -> Result<Analysis, DriverError> {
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

/// Creates the report, refusing to replace the one of another matching unit
fn write_report(path: &Path, report: &DriverReport) -> Result<(), DriverError> {
    let create_error = |source| DriverError::CreateReport {
        path: path.display().to_string(),
        source,
    };
    let text = serde_json::to_vec_pretty(report)?;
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
