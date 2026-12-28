//! Keeps functions with a contract about the executable in that file and records how it was built
//!
//! The driver adds one static to the crate that owns the functions. Its value leads to a table of
//! function pointers that only the compiler can write, because the paths of private functions are
//! not visible from the crate root. The linker has to keep the table, so it also has to keep a body
//! of every function in it, even when each call was inlined. Names, linkage and inlining of the
//! functions stay as they are
//!
//! In an executable, the table also has the compiler items that start a panic. The reader knows them
//! by these addresses and not by a name in the file, which a program can choose or remove

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs, io,
    path::{Path, PathBuf, absolute},
    process::ExitCode,
    sync::OnceLock,
};

use bloodlust_checker::{
    command::unit::UnitOptions,
    machine::{
        BuildInputs, ENTRY_SECTION, ENTRY_TABLE_MAGIC, FileDigest, LinkedCrate, MACHINE_MARKERS,
        MACHINE_REQUEST_ENV, MachineRequest, UnitBuild, UnitRecord, UnitRequest,
    },
    policy::{CompilerCommit, ExpectedRoot, PanicMode, TargetKind},
    report::{EMIT_MARKERS_ENV, SourceFiles},
};
use rustc_abi::{Align, Size};
use rustc_ast::ast::{self, Mutability};
use rustc_attr_ir::lang_items::LangItem;
use rustc_codegen_ssa::back::link::linker_and_flavor;
use rustc_driver::{Callbacks, Compilation};
use rustc_hir::def_id::{CrateNum, DefId, LOCAL_CRATE};
use rustc_interface::{
    DEFAULT_QUERY_PROVIDERS,
    interface::{Compiler, Config},
};
use rustc_middle::{
    middle::{codegen_fn_attrs::CodegenFnAttrFlags, exported_symbols::ExportedSymbol},
    mir::interpret::{
        AllocId, Allocation, CTFE_ALLOC_SALT, CtfeProvenance, EvalStaticInitializerRawResult,
        Pointer, Scalar, alloc_range,
    },
    ty::{Instance, TyCtxt, TypingEnv, print::with_no_visible_paths},
};
use rustc_parse::{
    lexer::StripTokens,
    new_parser_from_source_str,
    parser::{AllowConstBlockItems, ForceCollect},
};
use rustc_session::{
    config::{LinkerPluginLto, Lto, OutFileName},
    output::out_filename,
};
use rustc_span::{FileName, Symbol};
use rustc_structures::CrateType;
use thiserror::Error;

use super::{
    DriverError, compile, input,
    marker::{self, MarkedItem},
    observed_features, replace, standard, utf8_env,
    wrapper::{Invocation, WrappedCompiler, WrapperError},
};

/// Name of the added static, which a crate with the same name at its root cannot also declare
const TABLE: &str = "__BLOODLUST_ENTRIES";

/// Functions of the standard library that start a panic with a payload of any type, and that hand
/// every panic to the unwinder, also a resumed one
const RAISE: [&str; 2] = [
    "std::panicking::panic_with_hook",
    "std::panicking::rust_panic",
];

/// The only target whose machine code the reader knows
const TRIPLE: &str = "x86_64-unknown-linux-gnu";

/// Words of the static: the magic number, the build digest, the count and the pointer to the table
///
/// It has to be declared before the contracts of the crate are known
const WORDS: usize = 7;

// rustc's query providers are function pointers, and each driver process compiles one crate
static SELECTED: OnceLock<Selected> = OnceLock::new();

#[derive(Debug)]
struct Selected {
    unit: UnitRequest,
    record: PathBuf,
    compiler: CompilerCommit,
}

/// Request or build that cannot give evidence about an executable
#[derive(Debug, Error)]
pub enum EntryError {
    #[error("cannot read the machine request")]
    Request(#[source] io::Error),
    #[error("the machine request is invalid")]
    Parse(#[source] serde_json::Error),
    #[error("the standard library does not start a panic in the reviewed functions")]
    PanicStart,
    #[error("cannot resolve the function pointer adapter of `{0}`")]
    Adapter(String),
    #[error("no unique input check belongs to `{0}`")]
    Input(String),
    #[error("a contract about the executable needs the target {TRIPLE}, this build is for {0}")]
    Target(String),
    #[error(
        "cannot judge a contract about the executable with `{0}`, which adds code that the shipped program does not have"
    )]
    Instrumented(&'static str),
    #[error(
        "cannot judge a contract about the executable with `-C linker-plugin-lto`, which leaves code generation to the linker. `lto` in the profile works"
    )]
    LinkerPlugin,
    #[error("the crate is no library or executable with a file on disk")]
    Output,
    #[error(
        "the source files changed while `cargo bloodlust build` ran, so its two steps read different ones. Run it again"
    )]
    ChangedSources,
    #[error("cannot write the record or read the executable `{path}`")]
    File { path: PathBuf, source: io::Error },
}

/// Runs this process for a machine build when the environment asks for one
pub fn requested() -> Result<Option<ExitCode>, DriverError> {
    let Some(path) = utf8_env(MACHINE_REQUEST_ENV)? else {
        return Ok(None);
    };
    let text = fs::read(&path).map_err(EntryError::Request)?;
    let request: MachineRequest = serde_json::from_slice(&text).map_err(EntryError::Parse)?;

    run(&request, &path).map(Some)
}

fn run(request: &MachineRequest, path: &str) -> Result<ExitCode, DriverError> {
    let mut args = env::args_os().skip(1);
    let rustc = args.next().ok_or(WrapperError::MissingCompiler)?;
    let args = args.collect::<Vec<_>>();
    let options = UnitOptions::parse(&args).map_err(WrapperError::from)?;
    let invocation = Invocation { rustc, args };
    // host tools are not part of the executable, and Cargo gives them no triple
    if options.target().is_none() {
        return Err(replace(invocation.command()));
    }

    let package = utf8_env("CARGO_PKG_NAME")?;
    let directory = utf8_env("CARGO_MANIFEST_DIR")?.map(PathBuf::from);
    let selected = request.units.iter().find(|unit| {
        directory.as_deref() == Some(&*unit.directory)
            && options.selects(package.as_deref(), &unit.package, &unit.target)
    });
    if let Some(unit) = selected {
        // SAFETY: the compiler starts later, so this process still has only its first thread
        unsafe { marker::request(MACHINE_MARKERS) };
        SELECTED
            .set(Selected {
                unit: unit.clone(),
                record: request.record_path(unit),
                compiler: WrappedCompiler::query(&invocation.rustc)?.commit,
            })
            .expect("one crate per process");
    } else {
        // SAFETY: rustc has not started any threads yet
        unsafe { env::remove_var(EMIT_MARKERS_ENV) };
    }
    let mut callbacks = Keep {
        request: path.to_owned(),
        built: None,
        failure: None,
    };
    let status = compile(&invocation, &mut callbacks)?;
    if let Some(error) = callbacks.failure {
        return Err(error);
    }
    if status == ExitCode::SUCCESS
        && let Some(built) = callbacks.built
    {
        built.record()?;
    }

    Ok(status)
}

struct Keep {
    request: String,
    built: Option<Built>,
    failure: Option<DriverError>,
}

/// Selected crate whose code is being generated
struct Built {
    record: &'static Path,
    unit: UnitBuild,
    /// Path of the linked file, absent for a library
    executable: Option<PathBuf>,
}

impl Built {
    /// Writes the record after the linker is done, because it holds the hash of the executable
    fn record(self) -> Result<(), EntryError> {
        let record = self.record;
        let named = |path: &Path| {
            let path = path.to_owned();
            move |source| EntryError::File { path, source }
        };
        let executable = self
            .executable
            .map(|path| fs::read(&path).map_err(named(&path)))
            .transpose()?
            .map(|bytes| FileDigest::of(&bytes));
        let text = serde_json::to_vec_pretty(&UnitRecord {
            build: self.unit,
            executable,
        })
        .map_err(EntryError::Parse)?;

        fs::write(record, text).map_err(named(record))
    }
}

impl Callbacks for Keep {
    fn config(&mut self, config: &mut Config) {
        // both sections come from the compiler of every crate, and the linker keeps them
        config.opts.unstable_opts.emit_stack_sizes = true;
        config
            .opts
            .cg
            .llvm_args
            .push("-emit-jump-table-sizes-section".to_owned());
        if SELECTED.get().is_none() {
            return;
        }
        // rustc tracks neither the request nor the overridden queries
        config.opts.incremental = None;
        let request = self.request.clone();
        config.track_state = Some(Box::new(move |session| {
            session
                .file_depinfo
                .borrow_mut()
                .insert(Symbol::intern(&request));
        }));
        config.override_queries = Some(|_, providers| {
            marker::provide(providers);
            providers.queries.codegen_fn_attrs = |tcx, id| {
                let mut attributes = (DEFAULT_QUERY_PROVIDERS.queries.codegen_fn_attrs)(tcx, id);
                if is_table(tcx, id.to_def_id()) {
                    attributes.flags |= CodegenFnAttrFlags::USED_LINKER;
                    attributes.link_section = Some(Symbol::intern(ENTRY_SECTION));
                }
                attributes
            };
            providers.queries.eval_static_initializer = |tcx, id| {
                if is_table(tcx, id.to_def_id()) {
                    table(tcx)
                } else {
                    (DEFAULT_QUERY_PROVIDERS.queries.eval_static_initializer)(tcx, id)
                }
            };
        });
    }

    fn after_crate_root_parsing(
        &mut self,
        compiler: &Compiler,
        krate: &mut ast::Crate,
    ) -> Compilation {
        if SELECTED.get().is_some() {
            // the value is replaced before anything reads it
            let source = format!("static {TABLE}: [usize; {WORDS}] = [0; {WORDS}];");
            let item = new_parser_from_source_str(
                &compiler.sess.psess,
                FileName::Custom("bloodlust entries".to_owned()),
                source,
                StripTokens::Nothing,
            )
            .ok()
            .and_then(|mut parser| {
                parser
                    .parse_item(ForceCollect::No, AllowConstBlockItems::No)
                    .ok()?
            });
            krate.items.push(item.expect("one static item"));
        }

        Compilation::Continue
    }

    fn after_analysis<'tcx>(&mut self, _compiler: &Compiler, tcx: TyCtxt<'tcx>) -> Compilation {
        if tcx.dcx().has_errors().is_some() {
            return Compilation::Continue;
        }
        let Some(selected) = SELECTED.get() else {
            return Compilation::Continue;
        };
        match prepare(tcx, selected) {
            Ok(built) => {
                self.built = Some(built);
                Compilation::Continue
            }
            Err(error) => {
                self.failure = Some(error);
                Compilation::Stop
            }
        }
    }
}

/// Refuses builds without a readable result, before any code is generated
fn prepare(tcx: TyCtxt<'_>, selected: &'static Selected) -> Result<Built, DriverError> {
    let session = tcx.sess;
    WrappedCompiler {
        commit: selected.compiler.clone(),
    }
    .require_linked(session.cfg_version)?;
    standard::verify(tcx)?;

    let triple = session.opts.target_triple.tuple();
    if triple != TRIPLE {
        return Err(EntryError::Target(triple.to_owned()).into());
    }
    if session.instrument_coverage() {
        return Err(EntryError::Instrumented("-C instrument-coverage").into());
    }
    if session.opts.cg.profile_generate.enabled() {
        return Err(EntryError::Instrumented("-C profile-generate").into());
    }
    // Cargo uses the same option for a library that rustc itself optimizes with the executable
    let is_executable = selected.unit.target.kind == TargetKind::Bin;
    if is_executable && !matches!(session.opts.cg.linker_plugin_lto, LinkerPluginLto::Disabled) {
        return Err(EntryError::LinkerPlugin.into());
    }
    let executable = match (selected.unit.target.kind, tcx.crate_types()) {
        (TargetKind::Lib, types) if types.contains(&CrateType::Rlib) => None,
        (TargetKind::Bin, [CrateType::Executable]) => {
            let outputs = tcx.output_filenames(());
            let name = tcx.crate_name(LOCAL_CRATE);
            match out_filename(session, CrateType::Executable, outputs, name) {
                OutFileName::Real(path) => Some(path),
                OutFileName::Stdout => return Err(EntryError::Output.into()),
            }
        }
        _ => return Err(EntryError::Output.into()),
    };
    if let Some(check) = &selected.unit.source_check
        && check.sources != source_files(tcx)
    {
        return Err(EntryError::ChangedSources.into());
    }

    Ok(Built {
        record: &selected.record,
        unit: unit_build(tcx, selected, &marker::discover(tcx)?)?.0,
        executable,
    })
}

fn is_table(tcx: TyCtxt<'_>, id: DefId) -> bool {
    id.is_local()
        && tcx
            .opt_parent(id)
            .is_some_and(|parent| parent.is_crate_root())
        && tcx
            .opt_item_name(id)
            .is_some_and(|name| name.as_str() == TABLE)
}

/// Builds the value of the added static
fn table(tcx: TyCtxt<'_>) -> EvalStaticInitializerRawResult<'_> {
    let selected = SELECTED.get().expect("only a selected crate has the table");
    // the compiler can ask for the value first, but `prepare` still reports the same error and
    // stops before any code is generated
    let contracts = marker::discover(tcx).unwrap_or_default();
    let build = unit_build(tcx, selected, &contracts);
    let digest = build.as_ref().ok().map(|(unit, _)| unit.digest());
    let functions = build
        .into_iter()
        .flat_map(|(_, entries)| entries)
        .map(|instance| tcx.reserve_and_set_fn_alloc(instance, CTFE_ALLOC_SALT))
        .collect::<Vec<_>>();

    let mut bytes = ENTRY_TABLE_MAGIC.to_vec();
    if let Some(digest) = digest {
        bytes.extend(digest.bytes());
    }
    bytes.extend((functions.len() as u64).to_le_bytes());
    let pointer = bytes.len();
    bytes.resize(8 * WORDS, 0);
    let mut header = Allocation::from_bytes(bytes, Align::EIGHT, Mutability::Mut, ());
    if !functions.is_empty() {
        let zeros = vec![0; 8 * functions.len()];
        let mut slots = Allocation::from_bytes(zeros, Align::EIGHT, Mutability::Mut, ());
        for (index, function) in functions.into_iter().enumerate() {
            point(tcx, &mut slots, 8 * index, function);
        }
        slots.mutability = Mutability::Not;
        let slots = tcx.reserve_and_set_memory_alloc(tcx.mk_const_alloc(slots));
        point(tcx, &mut header, pointer, slots);
    }
    header.mutability = Mutability::Not;

    Ok(tcx.mk_const_alloc(header))
}

/// Finds the functions that start or resume every panic, for the executable that contains them once
///
/// There are none without the reviewed standard library. A program then has a panic handler of its
/// own, and the compiler can copy that into any function
fn panic_starts(tcx: TyCtxt<'_>, unit: &UnitRequest) -> Result<Vec<DefId>, EntryError> {
    if unit.target.kind == TargetKind::Lib {
        return Ok(Vec::new());
    }
    let is_std = |krate: &CrateNum| {
        tcx.crate_name(*krate).as_str() == "std" && standard::reviewed(tcx, *krate)
    };
    let Some(krate) = tcx.crates(()).iter().copied().find(is_std) else {
        return Ok(Vec::new());
    };
    let items = tcx.lang_items();
    let exported = tcx.exported_non_generic_symbols(krate);
    let raise = RAISE.map(|name| {
        exported.iter().find_map(|(symbol, _)| match symbol {
            ExportedSymbol::NonGeneric(id) if defined_at(tcx, *id) == name => Some(*id),
            _ => None,
        })
    });

    [LangItem::PanicFmt, LangItem::PanicImpl]
        .map(|item| items.get(item))
        .into_iter()
        .chain(raise)
        .map(|start| start.ok_or(EntryError::PanicStart))
        .collect()
}

/// Names an item by its definition, although other paths can lead there
fn defined_at(tcx: TyCtxt<'_>, id: DefId) -> String {
    with_no_visible_paths!(tcx.def_path_str(id))
}

/// Writes the address of `target` into the eight bytes at `offset`
fn point(tcx: TyCtxt<'_>, table: &mut Allocation, offset: usize, target: AllocId) {
    let pointer = Pointer::new(CtfeProvenance::from(target), Size::ZERO);
    let slot = alloc_range(Size::from_bytes(offset), Size::from_bytes(8u64));

    table
        .write_scalar(&tcx, slot, Scalar::from_pointer(pointer, &tcx))
        .expect("the slot is inside the table");
}

/// Describes this compilation for the table and for the record
fn unit_build<'tcx>(
    tcx: TyCtxt<'tcx>,
    selected: &Selected,
    contracts: &[MarkedItem],
) -> Result<(UnitBuild, Vec<Instance<'tcx>>), DriverError> {
    let UnitRequest {
        package,
        target,
        source_check,
        ..
    } = selected.unit.clone();
    let library = (target.kind == TargetKind::Lib).then(|| crate_id(tcx, LOCAL_CRATE));
    let mut entries = Vec::new();
    let mut stack_adapters = BTreeSet::new();
    let mut input_guards = BTreeMap::new();
    for item in contracts
        .iter()
        .filter(|item| item.contract.executable_clause().is_some())
    {
        let id = item.def_id.to_def_id();
        let direct = Instance::mono(tcx, id);
        entries.push(direct);
        // the adapter supplies a location and calls the same body. Only the stack
        // check needs a second entry, since the adapter adds no panic of its own
        if item.contract.stack.is_some() && direct.def.requires_caller_location(tcx) {
            let adapter = Instance::resolve_for_fn_ptr(
                tcx,
                TypingEnv::fully_monomorphized(),
                id,
                direct.args,
            )
            .ok_or_else(|| EntryError::Adapter(item.path.to_string()))?;
            stack_adapters.insert(item.path.clone());
            entries.push(adapter);
        }
        if item.contract.no_panic == Some(PanicMode::IfValid) {
            let (failure, guard) = input::guard(tcx, item, direct)
                .ok_or_else(|| EntryError::Input(item.path.to_string()))?;
            input_guards.insert(item.path.clone(), guard);
            entries.push(failure);
        }
    }
    let contracts = contracts.iter().map(|item| ExpectedRoot {
        path: item.path.clone(),
        contract: item.contract.clone(),
    });
    let panic_starts = panic_starts(tcx, &selected.unit)?;
    entries.extend(panic_starts.iter().map(|&id| Instance::mono(tcx, id)));

    let fixed_function = input::fixed_function(tcx, library.is_none());
    let build = UnitBuild {
        package,
        target,
        features: observed_features(tcx)?,
        library,
        inputs: inputs(tcx, selected),
        contracts: contracts.collect(),
        stack_adapters,
        input_guards,
        fixed_function,
        panic_starts: panic_starts
            .into_iter()
            .map(|id| defined_at(tcx, id))
            .collect(),
        obligations: source_check.and_then(|check| check.obligations),
    };
    Ok((build, entries))
}

/// Hashes the files of the package that rustc read for this crate
pub fn source_files(tcx: TyCtxt<'_>) -> SourceFiles {
    let package = env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from);
    let is_own = |name: &FileName| {
        let FileName::Real(name) = name else {
            return false;
        };
        let path = name.local_path().and_then(|path| absolute(path).ok());
        path.zip(package.as_ref())
            .is_some_and(|(path, package)| path.starts_with(package))
    };
    let mut hashes = tcx
        .sess
        .source_map()
        .files()
        .iter()
        .filter(|file| !file.is_imported() && is_own(&file.name))
        .map(|file| file.src_hash.to_string())
        .collect::<Vec<_>>();
    hashes.sort();

    SourceFiles(hashes)
}

fn crate_id(tcx: TyCtxt<'_>, krate: CrateNum) -> String {
    format!("{:016x}", tcx.stable_crate_id(krate).as_u64())
}

fn inputs(tcx: TyCtxt<'_>, selected: &Selected) -> BuildInputs {
    let session = tcx.sess;
    let options = &session.opts;
    let mut target_features = session
        .internal_target_features
        .iter()
        .map(|feature| feature.to_string())
        .collect::<Vec<_>>();
    target_features.sort();
    let mut sources = session
        .source_map()
        .files()
        .iter()
        // the file of the added static has no content of the user
        .filter(|file| !file.is_imported() && !matches!(file.name, FileName::Custom(_)))
        .map(|file| file.src_hash.to_string())
        .collect::<Vec<_>>();
    sources.sort();
    let mut crates = tcx
        .crates(())
        .iter()
        .map(|&krate| LinkedCrate {
            name: tcx.crate_name(krate).to_string(),
            id: crate_id(tcx, krate),
            hash: tcx.crate_hash(krate).to_string(),
        })
        .collect::<Vec<_>>();
    crates.sort();

    BuildInputs {
        compiler: selected.compiler.clone(),
        triple: options.target_triple.tuple().to_owned(),
        optimize: format!("{:?}", options.optimize),
        panic: session.panic_strategy().desc().to_owned(),
        lto: match session.lto() {
            Lto::No => "off",
            Lto::Thin => "thin",
            Lto::ThinLocal => "thin-local",
            Lto::Fat => "fat",
        }
        .to_owned(),
        codegen_units: session.codegen_units().as_usize(),
        overflow_checks: session.overflow_checks(),
        red_zone: !options
            .cg
            .no_redzone
            .unwrap_or(session.target.disable_redzone),
        relocation_model: session.relocation_model().desc().to_owned(),
        cpu: options
            .cg
            .target_cpu
            .clone()
            .unwrap_or_else(|| session.target.cpu.to_string()),
        target_features,
        linker: linker_and_flavor(session).0.display().to_string(),
        link_args: options.cg.link_args.clone(),
        // the variant for crate hashes leaves out the paths of this build
        options: format!("{:016x}", options.dep_tracking_hash(true).as_u64()),
        sources,
        crates,
    }
}
