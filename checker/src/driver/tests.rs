//! Compiles real crates with the pinned compiler and inspects the graphs built from their MIR
#[path = "oracle.rs"]
mod oracle;

use std::{
    collections::{BTreeSet, VecDeque},
    env,
    ffi::OsString,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::{self, Command},
    sync::atomic::{AtomicU32, Ordering},
};

use bloodlust_checker::{
    command::unit::Requests,
    graph::{
        Edge, EdgeKind, EdgePath, Fact, Graph, Node, NodeBody, Observation, UnknownDimension,
        UnknownReason,
    },
    policy::{AllocationPolicy, FeatureSet, Profile, Service, Target, TargetKind},
    report::{
        Assumption, BuildIdentity, CallerOperation, CheckScope, DriverReport, DriverRequest,
        DriverTask, GraphSize, ProgramPart, RootReport,
    },
};
use rustc_driver::{Callbacks, Compilation};
use rustc_interface::interface::{Compiler, Config};
use rustc_middle::ty::TyCtxt;

use super::{
    DriverError, build_graph, duties, marker, rules, runtime,
    walk::ExpansionLimits,
    wrapper::{CargoUnit, Invocation, Unit, UnitOptions},
};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// Directory with the crates of one test
struct Workspace(PathBuf);

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Crate to compile, with the Cargo package it claims to come from
struct Source<'a> {
    name: &'a str,
    package: &'a str,
    text: &'a str,
    dependencies: &'a [&'a str],
    /// Compile like the shipped standard library, where MIR inlining already happened
    is_inlined: bool,
}

struct Inspect<F, T> {
    is_inlined: bool,
    unit: Unit,
    inspect: Option<F>,
    result: Option<T>,
}

impl<F, T> Callbacks for Inspect<F, T>
where
    F: FnOnce(TyCtxt<'_>) -> T + Send,
    T: Send,
{
    fn config(&mut self, config: &mut Config) {
        super::configure_mir(config);
        // synthetic controls cover unstable operations a stable user cannot write
        config.opts.unstable_features = rustc_feature::UnstableFeatures::Allow;
        if self.is_inlined {
            config.opts.unstable_opts.mir_opt_level = Some(3);
            config.opts.unstable_opts.inline_mir = Some(true);
        }
        if let Unit::Target {
            request: Some(request),
            ..
        } = &self.unit
        {
            marker::namespace(request.run_id.as_str());
            marker::register(config);
        }
    }

    fn after_analysis<'tcx>(&mut self, compiler: &Compiler, tcx: TyCtxt<'tcx>) -> Compilation {
        assert!(tcx.dcx().has_errors().is_none());
        if let Unit::Target {
            runtime: Some(candidate),
            ..
        } = &mut self.unit
        {
            candidate.after_analysis(compiler, tcx);
        }
        self.result = self.inspect.take().map(|inspect| inspect(tcx));

        Compilation::Continue
    }
}

impl Workspace {
    fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("bloodlust-driver-{}-{id}", process::id()));
        fs::create_dir(&path).unwrap();

        Self(path)
    }

    fn metadata(&self, name: &str) -> PathBuf {
        self.0.join(format!("lib{name}.rmeta"))
    }

    fn compile<T: Send>(
        &self,
        source: &Source<'_>,
        inspect: impl FnOnce(TyCtxt<'_>) -> T + Send,
    ) -> T {
        self.compile_with_flags(source, &["--edition=2024".into()], inspect)
    }

    fn compile_with_flags<T: Send>(
        &self,
        source: &Source<'_>,
        flags: &[String],
        inspect: impl FnOnce(TyCtxt<'_>) -> T + Send,
    ) -> T {
        let file = self.0.join(format!("{}.rs", source.name));
        fs::write(&file, source.text).unwrap();

        self.compile_file(&file, source, flags, inspect)
    }

    fn compile_file<T: Send>(
        &self,
        file: &Path,
        source: &Source<'_>,
        flags: &[String],
        inspect: impl FnOnce(TyCtxt<'_>) -> T + Send,
    ) -> T {
        let mut args = [
            "rustc",
            path_text(file),
            "--crate-type=lib",
            "--emit=metadata",
            "--cap-lints=allow",
            "--target=x86_64-unknown-linux-gnu",
            "--crate-name",
            source.name,
            "--out-dir",
            path_text(&self.0),
            "-L",
            path_text(&self.0),
        ]
        .map(str::to_owned)
        .to_vec();
        args.extend_from_slice(flags);
        for name in source.dependencies {
            args.push(format!("--extern={name}={}", self.metadata(name).display()));
        }

        // only the selected unit enables the attribute namespace
        let cargo = CargoUnit {
            bin_name: None,
            directory: None,
            package: Some(source.package.to_owned()),
            version: Some(env!("CARGO_PKG_VERSION").to_owned()),
            is_primary: source.name == "sample",
        };
        let mut selected = request(TargetKind::Lib, self.0.join("report.json"));
        selected.package = "sample".parse().unwrap();
        selected.target.name = "sample".parse().unwrap();
        let options =
            UnitOptions::parse(&args[1..].iter().map(OsString::from).collect::<Vec<_>>()).unwrap();
        let unit = Unit::classify(&options, &cargo, Requests::One(Box::new(selected))).unwrap();
        let mut callbacks = Inspect {
            is_inlined: source.is_inlined,
            unit,
            inspect: Some(inspect),
            result: None,
        };
        super::compiler_entrypoint(&args, &mut callbacks);
        if let Unit::Target {
            runtime: Some(candidate),
            ..
        } = callbacks.unit
        {
            candidate.record().unwrap();
        }
        callbacks.result.expect("the crate compiles")
    }

    fn dependency(&self, name: &str, package: &str, text: &str) {
        let source = Source {
            name,
            package,
            text,
            dependencies: &[],
            is_inlined: false,
        };
        self.compile(&source, |_| ());
    }

    /// Builds a procedural attribute with the pinned compiler
    fn attribute(&self) -> PathBuf {
        let source = self.0.join("bloodlust_macros.rs");
        fs::write(
            &source,
            r#"
            extern crate proc_macro;
            use proc_macro::TokenStream;
            #[proc_macro_attribute]
            pub fn contract(_: TokenStream, item: TokenStream) -> TokenStream { item }
        "#,
        )
        .unwrap();
        let args = [
            "rustc",
            path_text(&source),
            "--crate-type=proc-macro",
            "--edition=2024",
            "--out-dir",
            path_text(&self.0),
        ]
        .map(str::to_owned);
        super::compiler_entrypoint(&args, &mut rustc_driver::TimePassesCallbacks::default());
        self.0.join("libbloodlust_macros.so")
    }

    fn unreviewed_runtime(&self, flags: &[String]) {
        let mut flags = flags.to_vec();
        flags.extend([
            "--cfg=feature=\"contract\"".into(),
            "--cfg=feature=\"budget\"".into(),
        ]);
        self.compile_runtime(&flags, |_| ());
    }

    fn compile_runtime(&self, flags: &[String], inspect: impl FnOnce(TyCtxt<'_>) + Send) {
        let source = Source {
            name: "bloodlust",
            package: "bloodlust",
            text: "",
            dependencies: &[],
            is_inlined: false,
        };
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../src/lib.rs");
        self.compile_file(Path::new(root), &source, flags, inspect);
    }

    fn runtime(&self, features: &[&str]) {
        let mut flags = vec!["--edition=2024".into()];
        flags.extend(
            features
                .iter()
                .map(|feature| format!("--cfg=feature=\"{feature}\"")),
        );
        if features.contains(&"contract") {
            flags.push(format!(
                "--extern=bloodlust_macros={}",
                self.attribute().display()
            ));
        }
        let metadata = self.metadata("bloodlust");
        self.compile_runtime(&flags, |_| {
            // a pipelined consumer must find the lock before rustc can announce metadata
            assert!(!metadata.exists());
            let record = fs::File::open(metadata.with_added_extension("bloodlust")).unwrap();
            assert!(matches!(
                record.try_lock_shared(),
                Err(fs::TryLockError::WouldBlock)
            ));
        });
        assert!(runtime::verified([&metadata].into_iter()));
    }
}

fn path_text(path: &Path) -> &str {
    path.to_str().unwrap()
}

fn try_analyze(text: &str) -> Result<Checked, String> {
    let source = Source {
        name: "sample",
        package: "sample",
        text,
        dependencies: &[],
        is_inlined: false,
    };

    try_analyze_in(&Workspace::new(), &source, ExpansionLimits::DEFAULT)
}

fn try_analyze_in(
    workspace: &Workspace,
    source: &Source<'_>,
    limits: ExpansionLimits,
) -> Result<Checked, String> {
    workspace.compile(source, |tcx| {
        Checked::new(tcx, limits).map_err(|error| error.to_string())
    })
}

fn analyze(text: &str) -> Checked {
    try_analyze(text).unwrap()
}

fn analyze_with(workspace: &Workspace, text: &str, dependencies: &[&str]) -> Checked {
    let source = Source {
        name: "sample",
        package: "sample",
        text,
        dependencies,
        is_inlined: false,
    };

    try_analyze_in(workspace, &source, ExpansionLimits::DEFAULT).unwrap()
}

struct Checked {
    graph: Graph,
    assumptions: BTreeSet<Assumption>,
    reports: Vec<RootReport>,
}

/// Everything reachable from one root
struct Reached<'a> {
    graph: &'a Graph,
    nodes: Vec<&'a Node>,
}

impl Checked {
    fn new(tcx: TyCtxt<'_>, limits: ExpansionLimits) -> Result<Self, DriverError> {
        let checked = build_graph(tcx, limits)?;
        let reports = checked.input.reports(&checked.graph, &checked.callers)?;
        // tiny limits intentionally cut the two walks at different points
        if limits.instances == ExpansionLimits::DEFAULT.instances
            && limits.edges == ExpansionLimits::DEFAULT.edges
        {
            facts::compare_controls(tcx, &reports);
        }
        Ok(Self {
            graph: checked.graph,
            assumptions: checked.assumptions,
            reports,
        })
    }

    fn graph_reports(&self) -> &[RootReport] {
        &self.reports
    }

    fn root(&self, path: &str) -> Reached<'_> {
        let graph = &self.graph;
        let root = graph
            .roots()
            .iter()
            .find(|root| root.path.as_str() == path)
            .unwrap_or_else(|| panic!("no root {path}"));
        let mut order = vec![root.entry];
        let mut seen = BTreeSet::from([root.entry]);
        let mut pending = VecDeque::from([root.entry]);
        while let Some(id) = pending.pop_front() {
            for edge in edges(&graph.nodes()[id.index()]) {
                if seen.insert(edge.callee) {
                    order.push(edge.callee);
                    pending.push_back(edge.callee);
                }
            }
        }

        Reached {
            graph,
            nodes: order.iter().map(|id| &graph.nodes()[id.index()]).collect(),
        }
    }

    fn paths(&self) -> Vec<&str> {
        let roots = self.graph.roots();

        roots.iter().map(|root| root.path.as_str()).collect()
    }
}

fn edges(node: &Node) -> &[Edge] {
    match &node.body {
        NodeBody::Analyzed { edges, .. } => edges,
        NodeBody::Reviewed(_) | NodeBody::Opaque { .. } => &[],
    }
}

fn observations(node: &Node) -> &[Observation] {
    match &node.body {
        NodeBody::Analyzed { observations, .. } => observations,
        NodeBody::Opaque { known, .. } => known,
        NodeBody::Reviewed(_) => &[],
    }
}

impl<'a> Reached<'a> {
    fn services(&self) -> Vec<Service> {
        let leaves = self.nodes.iter().flat_map(|node| match &node.body {
            NodeBody::Reviewed(leaf) => leaf.services.iter().collect::<Vec<_>>(),
            _ => Vec::new(),
        });
        let observed = self
            .observed()
            .filter_map(|observation| match observation.fact {
                Fact::Service(service) => Some(service),
                _ => None,
            });

        leaves
            .chain(observed)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    fn may_allocate(&self) -> bool {
        self.nodes
            .iter()
            .any(|node| matches!(&node.body, NodeBody::Reviewed(leaf) if leaf.may_allocate))
            || self
                .observed()
                .any(|observation| observation.fact == Fact::MayAllocate)
    }

    /// Returns whether an operation can end in the allocation error handler
    fn may_exhaust(&self) -> bool {
        self.nodes
            .iter()
            .any(|node| matches!(&node.body, NodeBody::Reviewed(leaf) if leaf.may_exhaust))
            || self
                .observed()
                .any(|observation| observation.fact == Fact::MayExhaust)
    }

    /// Returns why services and allocation are not fully known
    ///
    /// Waiting and variation have reviews of their own, so one can be the only thing that is missing
    fn unknowns(&self) -> Vec<UnknownReason> {
        let bodies = self.nodes.iter().filter_map(|node| match &node.body {
            NodeBody::Opaque { missing, .. } => Some(*missing),
            _ => None,
        });
        let observed = self
            .observed()
            .filter_map(|observation| match observation.fact {
                Fact::Unknown(unknown) => Some(unknown),
                _ => None,
            });
        let mut unknowns = bodies.chain(observed).collect::<BTreeSet<_>>();
        unknowns.retain(|unknown| {
            !matches!(
                unknown.dimension,
                UnknownDimension::Waiting | UnknownDimension::Variation
            )
        });
        assert!(
            unknowns
                .iter()
                .all(|unknown| unknown.dimension == UnknownDimension::All)
        );

        unknowns.iter().map(|unknown| unknown.reason).collect()
    }

    fn rules(&self) -> BTreeSet<&'a str> {
        let leaves = self.nodes.iter().filter_map(|node| match &node.body {
            NodeBody::Reviewed(leaf) => Some(leaf.rule.as_str()),
            _ => None,
        });
        let observed = self
            .observed()
            .filter_map(|observation| observation.rule.as_ref())
            .map(|rule| rule.as_str());

        leaves.chain(observed).collect()
    }

    fn observed(&self) -> impl Iterator<Item = &'a Observation> + '_ {
        self.nodes.iter().flat_map(|node| observations(node))
    }

    fn node(&self, label: &str) -> &'a Node {
        self.nodes
            .iter()
            .find(|node| node.label == label)
            .unwrap_or_else(|| panic!("no node {label} in\n{}", self.dump()))
    }

    fn has_node(&self, label: &str) -> bool {
        self.nodes.iter().any(|node| node.label == label)
    }

    /// Returns the kind, path and line of every edge between two nodes
    fn calls(&self, from: &str, to: &str) -> Vec<(EdgeKind, EdgePath, u32)> {
        edges(self.node(from))
            .iter()
            .filter(|edge| self.graph.nodes()[edge.callee.index()].label == to)
            .map(|edge| {
                let line = edge
                    .site
                    .as_ref()
                    .map_or(0, |site| site.location.line.get());
                (edge.kind, edge.path, line)
            })
            .collect()
    }

    fn assert(&self, services: &[Service], may_allocate: bool, unknowns: &[UnknownReason]) {
        let actual = (self.services(), self.may_allocate(), self.unknowns());
        let expected = (services.to_vec(), may_allocate, unknowns.to_vec());
        assert_eq!(actual, expected, "\n{}", self.dump());
    }

    /// Lists only what matters when an expectation fails
    fn dump(&self) -> String {
        let mut text = String::new();
        for node in &self.nodes {
            match &node.body {
                NodeBody::Reviewed(leaf) => {
                    writeln!(text, "R {} [{}]", node.label, leaf.rule).unwrap();
                }
                NodeBody::Opaque { missing, .. } => {
                    writeln!(text, "OPAQUE {} {:?}", node.label, missing.reason).unwrap();
                }
                NodeBody::Analyzed { .. } => writeln!(text, "A {}", node.label).unwrap(),
            }
            for observation in observations(node) {
                writeln!(text, "    {:?} {}", observation.fact, observation.operation).unwrap();
            }
            for edge in edges(node) {
                let callee = &self.graph.nodes()[edge.callee.index()].label;
                writeln!(text, "    {:?} {:?} -> {callee}", edge.kind, edge.path).unwrap();
            }
        }

        text
    }
}

/// Marks a function the way the macro does, with an empty contract
const MARK: &str =
    r#"#[bloodlust_check_run_1::v2(schema = 2, effects(), alloc = "none", clauses())]"#;

fn marked(text: &str) -> String {
    text.replace("#[root]", MARK)
}

#[test]
fn every_rule_names_a_definition_of_the_pinned_library() {
    let source = Source {
        name: "sample",
        package: "sample",
        text: "",
        dependencies: &[],
        is_inlined: false,
    };
    let unbound = Workspace::new().compile(&source, |tcx| {
        let mut paths = rules::unbound_paths(tcx);
        paths.extend(duties::library::unbound_paths(tcx));
        duties::library::check_consumers(tcx);
        duties::library::check_unsafe_calls(tcx);
        paths
    });

    assert_eq!(unbound, Vec::<&str>::new());
}

#[test]
fn markers_become_roots_even_when_unused() {
    let checked = analyze(
        r#"
        #[bloodlust_check_run_1::v2(schema = 2, effects(clock, fs), alloc = "unlimited", clauses())]
        fn unused_private() {}

        pub mod scene {
            #[bloodlust_check_run_1::v2(bytes = 4096, alloc = "limited", effects(), allocations = 4, schema = 2, clauses())]
            pub fn draw() {
                #[bloodlust_check_run_1::v2(schema = 2, effects(), alloc = "none", clauses())]
                fn nested() {}
            }
        }

        fn unmarked() {}
        "#,
    );
    let mut paths = checked.paths();
    paths.sort_unstable();
    assert_eq!(
        paths,
        [
            "crate::scene::draw",
            "crate::scene::{fn draw}::nested",
            "crate::unused_private"
        ]
    );

    let roots = checked.graph.roots();
    let contract = |path: &str| {
        let root = roots.iter().find(|root| root.path.as_str() == path);
        root.unwrap().contract.clone()
    };
    let unused = contract("crate::unused_private");
    assert_eq!(
        unused.effects.iter().collect::<Vec<_>>(),
        [Service::Fs, Service::Clock]
    );
    assert_eq!(unused.allocation, AllocationPolicy::Unlimited);
    let AllocationPolicy::Limited(limits) = contract("crate::scene::draw").allocation else {
        panic!("the marker is limited");
    };
    assert_eq!(
        (limits.allocations(), limits.bytes()),
        (Some(4), Some(4096))
    );
    checked
        .root("crate::unused_private")
        .assert(&[], false, &[]);
}

#[test]
fn malformed_markers_are_protocol_failures() {
    let cases = [
        (
            r#"schema = 2, run_time_only, alloc = "unlimited", clauses()"#,
            "only a contract with just requires",
        ),
        (
            r#"schema = 2, run_time_only, alloc = "unlimited", clauses(stack = 64, requires = "true")"#,
            "only a contract with just requires",
        ),
        (
            r#"schema = 2, run_time_only, alloc = "none", clauses(requires = "true")"#,
            "only a contract with just requires",
        ),
        (
            r#"schema = 2, effects(), alloc = "none", clauses(requires = "true", requires = "true")"#,
            "field `requires` is repeated",
        ),
        (
            r#"schema = 2, effects(), alloc = "none", clauses(ensures = "")"#,
            "not a valid condition text",
        ),
        (
            r#"schema = 3, effects(), alloc = "none", clauses()"#,
            "marker schema 3 is not supported",
        ),
        (
            r#"effects(), alloc = "none", clauses()"#,
            "field `schema` is missing",
        ),
        (
            r#"schema = 2, alloc = "none", clauses()"#,
            "field `effects` is missing",
        ),
        (
            "schema = 2, effects(), clauses()",
            "field `alloc` is missing",
        ),
        (
            r#"schema = 2, schema = 2, effects(), alloc = "none", clauses()"#,
            "field `schema` is repeated",
        ),
        (
            r#"schema = 2, effects(), alloc = "none", extra = 1, clauses()"#,
            "unknown field `extra`",
        ),
        (
            r#"schema = 2, effects(gpu), alloc = "none", clauses()"#,
            "`gpu` is not a valid service",
        ),
        (
            r#"schema = 2, effects(fs, fs), alloc = "none", clauses()"#,
            "service `fs` is listed more than once",
        ),
        (
            r#"schema = 2, effects(), alloc = "some", clauses()"#,
            "allocation kind `some` is not supported",
        ),
        (
            r#"schema = 2, effects(), alloc = "none", bytes = 1, clauses()"#,
            "cannot have numeric limits",
        ),
        (
            r#"schema = 2, effects(), alloc = "limited", clauses()"#,
            "needs `allocations`, `bytes` or both",
        ),
        (
            r#"schema = 2, effects(), alloc = "limited", bytes = 1u64, clauses()"#,
            "unsuffixed decimal",
        ),
        (
            r#"schema = 2, effects(), alloc = "limited", bytes = 0x10, clauses()"#,
            "unsuffixed decimal",
        ),
        (
            r#"schema = 2, effects(), alloc = "limited", bytes = 18446744073709551616, clauses()"#,
            "unsuffixed decimal",
        ),
        (
            r#"schema = 2 effects(), alloc = "none", clauses()"#,
            "expected `,`",
        ),
        (
            r#"schema = 2, effects(), alloc = "none""#,
            "field `clauses` is missing",
        ),
        (
            r#"schema = 2, effects(), alloc = "none", steps, clauses()"#,
            "unknown field `steps`",
        ),
        (
            r#"schema = 2, effects(), alloc = "none", clauses(steps, steps)"#,
            "field `steps` is repeated",
        ),
        (
            r#"schema = 2, effects(), alloc = "none", clauses(copies)"#,
            "expected `=`",
        ),
        (
            r#"schema = 2, effects(), alloc = "none", clauses(no_unwind)"#,
            "unknown clause `no_unwind`",
        ),
        (
            r#"schema = 2, effects(), alloc = "none", clauses(stack)"#,
            "expected `=`",
        ),
        (
            r#"schema = 2, effects(), alloc = "none", clauses(stack = 1, stack = 1)"#,
            "field `stack` is repeated",
        ),
        (
            r#"schema = 2, effects(), alloc = "none", clauses(no_panic, no_panic)"#,
            "field `no_panic` is repeated",
        ),
        (
            r#"schema = 1, effects(), alloc = "none", clauses()"#,
            "marker schema 1 is not supported, expected 2",
        ),
    ];
    for (fields, expected) in cases {
        let error = try_analyze(&format!(
            "#[bloodlust_check_run_1::v2({fields})] fn draw() {{}}"
        ));
        let error = error
            .err()
            .unwrap_or_else(|| panic!("{fields} is accepted"));
        assert!(error.contains(expected), "{fields}: {error}");
    }

    let placed = [
        (
            format!("{MARK} {MARK} fn draw() {{}}"),
            "more than one marker",
        ),
        (
            format!("fn draw({MARK} a: u8) {{}}"),
            "only an item can carry a marker",
        ),
        (
            "#[bloodlust_check_run_1::v1()] fn draw() {}".to_owned(),
            "unknown attribute `v1`",
        ),
        (
            "#[bloodlust_check_run_1::v2] fn draw() {}".to_owned(),
            "arguments in parentheses",
        ),
    ];
    for (text, expected) in placed {
        let error = try_analyze(&text)
            .err()
            .unwrap_or_else(|| panic!("{text} is accepted"));
        assert!(error.contains(expected), "{text}: {error}");
    }
}

#[test]
fn clauses_about_an_executable_need_functions_with_one_body() {
    let limited = "#[bloodlust_check_run_1::v2(schema = 2, effects(), alloc = \"unlimited\", clauses(stack = 64))]";
    let refused = [
        ("LIMIT fn draw<T>(_: T) {}", "not a generic function"),
        (
            "LIMIT fn draw<const N: usize>() {}",
            "not a generic function",
        ),
        (
            "struct List<T>(T); impl<T> List<T> { LIMIT fn draw() {} }",
            "not a generic function",
        ),
        (
            "trait Draw { LIMIT fn draw() {} }",
            "not trait declaration, put the contract on the implementation",
        ),
        ("LIMIT async fn draw() {}", "not async function"),
    ];
    for (text, expected) in refused {
        for clause in ["stack = 64", "no_panic"] {
            let marked = limited.replace("stack = 64", clause);
            let error = try_analyze(&text.replace("LIMIT", &marked))
                .err()
                .unwrap_or_else(|| panic!("{text} is accepted"));
            assert!(error.contains("invalid contract marker at "), "{error}");
            assert!(error.contains(expected), "{text}: {error}");
        }
    }

    let checked = analyze(
        &"trait Draw { fn draw(); } struct List<T>(T);
          impl Draw for List<u8> { LIMIT fn draw() {} }
          LIMIT fn lifetimes<'a>(a: &'a str) -> &'a str { a }"
            .replace("LIMIT", limited),
    );
    assert_eq!(checked.paths().len(), 2);
    let limits = checked.graph.roots().iter().map(|root| root.contract.stack);
    assert!(limits.eq([Some(64), Some(64)]));
}

#[test]
fn unsupported_items_stay_visible_as_failed_roots() {
    let checked = analyze(&marked(
        r#"
        pub trait Draw { #[root] fn required(); #[root] fn provided() {} }
        #[root] async fn suspended() {}
        #[root] unsafe fn unchecked() {}
        #[root] extern "C" fn foreign() {}
        #[root] const fn evaluated() {}
        #[bloodlust_check_run_1::v2(schema = 2, effects(), alloc = "none-static-only", clauses())]
        const fn identity<T>(value: T) -> T { value }
        #[root] struct Data;
        #[root] fn lifetimes<'a>(a: &'a str, _: &str) -> &'a str { a }
        "#,
    ));
    let unsupported = [
        "crate::Draw::required",
        "crate::Draw::provided",
        "crate::suspended",
        "crate::unchecked",
        "crate::foreign",
        "crate::evaluated",
        "crate::Data",
    ];
    for path in unsupported {
        let root = checked.root(path);
        assert!(
            matches!(root.nodes[0].body, NodeBody::Opaque { .. }),
            "{path}"
        );
        root.assert(&[], false, &[UnknownReason::UnsupportedRoot]);
    }
    checked.root("crate::lifetimes").assert(&[], false, &[]);
    checked.root("crate::identity<T>").assert(&[], false, &[]);
    assert_eq!(checked.paths().len(), unsupported.len() + 2);
}

#[test]
fn services_are_found_behind_helpers_with_their_locations() {
    let checked = analyze(&marked(
        "use std::time::Instant;
#[root] fn draw(frame: u32) -> u32 {
    if frame > 1_000_000 { shade() } else { 0 }
}
fn shade() -> u32 {
    Instant::now();
    7
}",
    ));
    let root = checked.root("crate::draw");
    root.assert(&[Service::Clock], false, &[]);
    assert_eq!(
        root.calls("sample::draw", "sample::shade"),
        [(EdgeKind::Call, EdgePath::Normal, 3)]
    );
    assert_eq!(
        root.calls("sample::shade", "std::time::Instant::now"),
        [(EdgeKind::Call, EdgePath::Normal, 6)]
    );
    let site = edges(root.node("sample::shade"))[0]
        .site
        .clone()
        .unwrap()
        .location;
    assert!(site.file.ends_with("sample.rs"), "{}", site.file);
    assert_eq!(site.column.get(), 5);
    assert!(root.rules().contains("clock::instant-now"));
}

#[test]
fn every_service_family_is_classified() {
    let checked = analyze(&marked(
        r#"
        use std::{env, ffi::OsString, fs::{self, File}, io::{self, BufRead, Read, Write}, net::*, path::PathBuf,
            process::{Child, Command, ExitStatus, Output}, time::*};
        #[root] fn clock_instant() -> Instant { Instant::now() }
        #[root] fn clock_elapsed(a: Instant) -> Duration { a.elapsed() }
        #[root] fn clock_system() -> SystemTime { SystemTime::now() }
        #[root] fn clock_system_elapsed(a: SystemTime) -> bool { a.elapsed().is_ok() }
        #[root] fn fs_read(p: &str) -> io::Result<Vec<u8>> { fs::read(p) }
        #[root] fn fs_text(p: &str) -> io::Result<String> { fs::read_to_string(p) }
        #[root] fn fs_write(p: &str) -> io::Result<()> { fs::write(p, b"x") }
        #[root] fn fs_open(p: &str) -> io::Result<File> { File::open(p) }
        #[root] fn fs_create(p: &str) -> io::Result<File> { File::create(p) }
        #[root] fn fs_options(p: &str) -> io::Result<File> { File::options().read(true).open(p) }
        #[root] fn fs_handle_read(f: &mut File, b: &mut [u8]) -> io::Result<usize> { f.read(b) }
        #[root] fn fs_shared_read(mut f: &File, b: &mut [u8]) -> io::Result<()> { f.read_exact(b) }
        #[root] fn fs_handle_write(f: &mut File, b: &[u8]) -> io::Result<()> { f.write_all(b) }
        #[root] fn fs_close(_f: File) {}
        #[root] fn fs_formatted(f: &mut File, n: u32) -> io::Result<()> { write!(f, "a {n}") }
        #[root] fn fs_metadata(p: &str) -> io::Result<fs::Metadata> { fs::metadata(p) }
        #[root] fn fs_exists(p: &std::path::Path) -> bool { p.exists() }
        #[root] fn fs_remove(p: &str) -> io::Result<()> { fs::remove_file(p) }
        #[root] fn fs_directory(p: &str) -> io::Result<()> { fs::create_dir_all(p) }
        #[root] fn net_connect() -> io::Result<TcpStream> { TcpStream::connect("127.0.0.1:80") }
        #[root] fn net_connect_to(a: SocketAddr) -> io::Result<TcpStream> { TcpStream::connect(a) }
        #[root] fn net_listen(a: SocketAddr) -> io::Result<TcpListener> { TcpListener::bind(a) }
        #[root] fn net_udp() -> io::Result<UdpSocket> { UdpSocket::bind(("127.0.0.1", 0)) }
        #[root] fn net_write(s: &mut TcpStream) -> io::Result<usize> { s.write(b"x") }
        #[root] fn stdio_in() -> io::Stdin { io::stdin() }
        #[root] fn stdio_out(b: &[u8]) -> io::Result<()> { io::stdout().write_all(b) }
        #[root] fn stdio_formatted() -> io::Result<()> { writeln!(io::stdout(), "a") }
        #[root] fn stdio_line(s: &mut String) -> io::Result<usize> { io::stdin().lock().read_line(s) }
        #[root] fn stdio_lock(b: &[u8]) -> io::Result<()> { io::stdout().lock().write_all(b) }
        #[root] fn stdio_error() -> io::Stderr { io::stderr() }
        #[root] fn stdio_print(n: u32, s: &str) { println!("{n} {s}"); eprintln!("x"); }
        #[root] fn env_var() -> Result<String, env::VarError> { env::var("A") }
        #[root] fn env_var_os() -> Option<OsString> { env::var_os("A") }
        #[root] fn env_args() -> env::Args { env::args() }
        #[root] fn env_args_os() -> env::ArgsOs { env::args_os() }
        #[root] fn env_directory() -> io::Result<PathBuf> { env::current_dir() }
        #[root] fn process_spawn(c: &mut Command) -> io::Result<Child> { c.spawn() }
        #[root] fn process_output(c: &mut Command) -> io::Result<Output> { c.output() }
        #[root] fn process_status() -> io::Result<ExitStatus> { Command::new("ls").arg("-l").status() }
        "#,
    ));
    assert_eq!(checked.paths().len(), 39);
    for path in checked.paths() {
        let name = path.strip_prefix("crate::").unwrap();
        let service = name.split('_').next().unwrap().parse::<Service>().unwrap();
        let root = checked.root(path);
        assert_eq!(root.services(), [service], "{path}\n{}", root.dump());
        // the command owns boxed `pre_exec` closures, which its destructor drops
        if name != "process_status" {
            assert_eq!(root.unknowns(), [], "{path}\n{}", root.dump());
        }
    }
    assert!(!checked.root("crate::clock_instant").may_allocate());
    assert!(!checked.root("crate::fs_handle_read").may_allocate());
    assert!(checked.root("crate::fs_read").may_allocate());
}

#[test]
fn pure_and_preallocated_functions_are_clean() {
    let checked = analyze(&marked(
        r#"
        use std::{cell::RefCell, io::{self, Write}, sync::atomic::{AtomicU32, Ordering}, time::*};
        #[root] fn arithmetic(a: u32, b: u32) -> u32 { (a / b).pow(2) + a % b }
        #[root] fn floats(a: f32) -> f32 { a.sqrt().max(1.0).clamp(0.0, 2.0).sin() + a.floor() }
        #[root] fn index(a: &[u32], i: usize) -> u32 { a[i] + a[1..i].len() as u32 }
        #[root] fn iterate(a: &[u32]) -> u32 { a.iter().filter(|x| **x > 2).map(|x| x * 2).sum() }
        #[root] fn copy(a: &mut [u8], b: &[u8]) { a.copy_from_slice(b); a.fill(0); a.swap(0, 1); }
        #[root] fn chunks(a: &mut [u8]) { for c in a.chunks_exact_mut(4) { c[0] = 1; } }
        #[root] fn compare(a: Instant, b: Instant) -> bool { a < b && a != b }
        #[root] fn subtract(a: Instant, b: Instant) -> Duration { a.duration_since(b) + (a - b) }
        #[root] fn compare_system(a: SystemTime, b: SystemTime) -> bool { a <= b }
        #[root] fn write_slice(mut out: &mut [u8], b: &[u8]) -> io::Result<()> { out.write_all(b) }
        #[root] fn free(_v: Vec<u32>) {}
        #[root] fn shrink_length(v: &mut Vec<u8>) { v.truncate(4); v.pop(); v.clear(); }
        #[root] fn check(a: Option<u32>) -> u32 { assert!(a.is_some(), "bad {a:?}", a = 1); a.unwrap() }
        #[root] fn opaque_value(a: u32) -> u32 { std::hint::black_box(a) }
        #[root] fn borrow(a: &RefCell<u32>) { *a.borrow_mut() += 1; }
        #[root] fn atomic(a: &AtomicU32) -> u32 { a.fetch_add(1, Ordering::SeqCst) }
        #[root] fn text(a: &str) -> usize { a.trim().len() + a.chars().count() }
        "#,
    ));
    for path in checked.paths() {
        checked.root(path).assert(&[], false, &[]);
    }
    assert_eq!(checked.paths().len(), 17);
    assert!(checked.assumptions.contains(&Assumption::PanicMachinery));
    assert!(
        checked
            .assumptions
            .contains(&Assumption::AllocatorInternals)
    );
    assert!(
        !checked
            .assumptions
            .contains(&Assumption::MeterInstrumentation)
    );
}

#[test]
fn potential_allocation_is_found_without_running() {
    let checked = analyze(&marked(
        r#"
        use std::{alloc::{GlobalAlloc, Layout, System}, io::{self, Write}};
        #[root] fn push(v: &mut Vec<u32>) { v.push(1) }
        #[root] fn reserve(v: &mut Vec<u32>) { v.reserve(1) }
        #[root] fn literal() -> Vec<u32> { vec![1, 2, 3] }
        #[root] fn repeated(n: usize) -> Vec<u32> { vec![0; n] }
        #[root] fn boxed() -> Box<u32> { Box::new(1) }
        #[root] fn to_vec(a: &[u8]) -> Vec<u8> { a.to_vec() }
        #[root] fn collect(a: &[u8]) -> Vec<u8> { a.iter().map(|x| x + 1).collect() }
        #[root] fn string(a: &mut String) { a.push_str("x") }
        #[root] fn string_format(a: &mut String, n: u32) -> std::fmt::Result { std::fmt::Write::write_fmt(a, format_args!("{n}")) }
        #[root] fn number(n: u32) -> String { n.to_string() }
        #[root] fn format(n: u32) -> String { format!("{n:>4}") }
        #[root] fn write(v: &mut Vec<u8>, b: &[u8]) -> io::Result<()> { v.write_all(b) }
        #[root] fn global(l: Layout) -> *mut u8 { unsafe { std::alloc::alloc(l) } }
        #[root] fn zeroed(l: Layout) -> *mut u8 { unsafe { std::alloc::alloc_zeroed(l) } }
        #[root] fn resize(p: *mut u8, l: Layout) -> *mut u8 { unsafe { std::alloc::realloc(p, l, 1) } }
        #[root] fn system(l: Layout) -> *mut u8 { unsafe { System.alloc(l) } }
        "#,
    ));
    for path in checked.paths() {
        checked.root(path).assert(&[], true, &[]);
    }
    assert_eq!(checked.paths().len(), 16);

    let push = checked.root("crate::push");
    let observation = &observations(push.nodes[0])[0];
    assert_eq!(observation.fact, Fact::MayAllocate);
    assert_eq!(observation.operation, "alloc::vec::Vec::push");
    assert!(observation.site.is_some());
}

#[test]
fn instances_of_one_generic_function_stay_separate() {
    let checked = analyze(&marked(
        r#"
        use std::time::Instant;
        trait Clock { fn sample(&self) -> u64; }
        struct Fixed; struct HostClock(Instant);
        impl Clock for Fixed { fn sample(&self) -> u64 { 7 } }
        impl Clock for HostClock { fn sample(&self) -> u64 { self.0.elapsed().as_secs() } }
        impl<T: Clock> Clock for &T { fn sample(&self) -> u64 { (**self).sample() } }
        fn sample<C: Clock>(clock: C) -> u64 { clock.sample() }
        #[root] fn fixed() -> u64 { sample(Fixed) + sample(&Fixed) }
        #[root] fn host(start: Instant) -> u64 { sample(&HostClock(start)) }
        "#,
    ));
    let fixed = checked.root("crate::fixed");
    fixed.assert(&[], false, &[]);
    assert!(
        fixed.has_node("sample::sample::<sample::Fixed>"),
        "{}",
        fixed.dump()
    );
    let host = checked.root("crate::host");
    host.assert(&[Service::Clock], false, &[]);
    assert!(!host.has_node("sample::sample::<sample::Fixed>"));
}

#[test]
fn operators_conversions_and_closures_are_followed() {
    let checked = analyze(&marked(
        r#"
        use std::{ops::Add, path::Path, time::Instant};
        struct Units(u32);
        impl Add for Units { type Output = Units; fn add(self, o: Units) -> Units { Instant::now(); Units(self.0 + o.0) } }
        impl From<u32> for Units { fn from(value: u32) -> Units { Instant::now(); Units(value) } }
        impl Clone for Units { fn clone(&self) -> Units { Instant::now(); Units(self.0) } }
        struct Tricky;
        impl AsRef<Path> for Tricky { fn as_ref(&self) -> &Path { Instant::now(); Path::new("x") } }
        fn once(f: impl FnOnce()) { f() }
        fn many(mut f: impl FnMut()) { f() }
        fn shared(f: impl Fn()) { f() }
        #[root] fn operator(a: Units, b: Units) -> u32 { (a + b).0 }
        #[root] fn conversion(a: u32) -> u32 { let b: Units = a.into(); b.0 }
        #[root] fn question(a: Result<u8, u32>) -> Result<u8, Units> { Ok(a?) }
        #[root] fn cloned(a: &(u8, Units)) -> u32 { a.clone().1.0 }
        #[root] fn closure_once() { once(|| { Instant::now(); }) }
        #[root] fn closure_mut() { let mut n = 0; many(|| { n += 1; Instant::now(); }) }
        #[root] fn closure_shared() { shared(|| { Instant::now(); }) }
        #[root] fn function_item() { fn tick() { Instant::now(); } once(tick) }
        #[root] fn callback_in_path() { let _ = std::fs::File::open(Tricky).map(std::mem::forget); }
        "#,
    ));
    for path in checked.paths() {
        let root = checked.root(path);
        assert!(
            root.services().contains(&Service::Clock),
            "{path}\n{}",
            root.dump()
        );
    }
    let path = checked.root("crate::callback_in_path");
    assert_eq!(path.services(), [Service::Fs, Service::Clock]);
}

#[test]
fn destructors_are_edges() {
    let checked = analyze(&marked(
        r#"
        use std::time::Instant;
        struct Timed;
        impl Drop for Timed { fn drop(&mut self) { Instant::now(); } }
        struct Outer { _a: u32, _inner: (u8, [Timed; 2]) }
        struct Allocating;
        impl Drop for Allocating { fn drop(&mut self) { let _ = Box::new(1); } }
        fn step() {}
        #[root] fn parameter(_a: Allocating) {}
        #[root] fn local() { let _t = Timed; step(); }
        #[root] fn nested(_o: Outer) {}
        #[root] fn vector(_v: Vec<Timed>) {}
        #[root] fn plain(_v: Vec<u32>, _o: Option<u8>) {}
        #[root] fn failed(a: Result<u8, Timed>) -> u8 { match a { Ok(a) => a, Err(_) => 0 } }
        "#,
    ));
    let parameter = checked.root("crate::parameter");
    parameter.assert(&[], true, &[]);
    assert_eq!(
        parameter.calls("sample::parameter", "drop of sample::Allocating")[0].0,
        EdgeKind::Drop
    );

    let local = checked.root("crate::local");
    local.assert(&[Service::Clock], false, &[]);
    let paths = local.calls("sample::local", "drop of sample::Timed");
    let paths = paths
        .iter()
        .map(|(kind, path, _)| (*kind, *path))
        .collect::<BTreeSet<_>>();
    assert_eq!(
        paths,
        BTreeSet::from([
            (EdgeKind::Drop, EdgePath::Normal),
            (EdgeKind::Drop, EdgePath::Cleanup)
        ])
    );

    checked
        .root("crate::nested")
        .assert(&[Service::Clock], false, &[]);
    checked
        .root("crate::vector")
        .assert(&[Service::Clock], false, &[]);
    checked
        .root("crate::failed")
        .assert(&[Service::Clock], false, &[]);
    checked.root("crate::plain").assert(&[], false, &[]);
}

#[test]
fn a_panicking_helper_does_not_hide_the_destructor_of_its_value() {
    let checked = analyze(&marked(
        r#"
        use std::time::Instant;
        #[derive(Debug)] struct Failure;
        impl Drop for Failure { fn drop(&mut self) { Instant::now(); } }
        #[root] fn unwrapped(a: Result<u8, Failure>) -> u8 { a.unwrap() }
        "#,
    ));
    assert_eq!(
        checked.root("crate::unwrapped").services(),
        [Service::Clock]
    );
}

#[test]
fn dependency_bodies_are_walked_without_inline_hints() {
    let workspace = Workspace::new();
    workspace.dependency(
        "lighting",
        "lighting",
        r#"
        #![feature(register_tool)]
        #![register_tool(bloodlust_check_run_1)]
        #[inline(never)] pub fn shade(night: bool) -> u32 { if night { settings() } else { 1 } }
        fn settings() -> u32 { std::fs::read("settings").map_or(0, |bytes| bytes.len() as u32) }
        pub fn clean() -> u32 { 1 }
        #[bloodlust_check_run_1::v2(schema = 2, effects(), alloc = "none", clauses())] pub fn own_contract() {}
        "#,
    );
    let checked = analyze_with(
        &workspace,
        &marked(
            "extern crate lighting as lamps;
            #[root] fn draw() -> u32 { lamps::shade(false) }
            #[root] fn calm() -> u32 { lamps::clean() }",
        ),
        &["lighting"],
    );
    // a marker in a dependency is not a root of this target
    assert_eq!(checked.paths().len(), 2);
    let draw = checked.root("crate::draw");
    assert_eq!(draw.services(), [Service::Fs]);
    assert!(draw.has_node("lighting::settings"), "{}", draw.dump());
    checked.root("crate::calm").assert(&[], false, &[]);
}

#[test]
fn duty_unsafe_calls_use_the_inlined_caller() {
    use bloodlust_checker::{graph::duty::LossReason, policy::MustFinish};

    let source = Source {
        name: "sample",
        package: "sample",
        text: r#"
            #![feature(core_intrinsics, slice_index_methods, thread_local_internals)]
            use std::{mem::MaybeUninit, thread::JoinHandle, slice::SliceIndex};
            type Slot = MaybeUninit<JoinHandle<()>>;
            pub fn opaque(x: Slot) -> Slot { std::hint::black_box(x) }
            pub fn safe_first(xs: &[Slot]) -> Option<&Slot> { xs.first() }
            pub unsafe fn safe_key() -> std::thread::LocalKey<Slot> {
                unsafe { std::thread::LocalKey::new(|_| std::ptr::null()) }
            }
            pub unsafe fn safe_address(x: &'static std::thread::local_impl::EagerStorage<Slot>) -> *const Slot {
                unsafe { x.get() }
            }
            pub unsafe fn trait_call(p: *const [Slot]) -> *const Slot {
                unsafe { SliceIndex::get_unchecked(0usize, p) }
            }
            pub unsafe fn intrinsic(p: *const Slot) -> Slot {
                unsafe { std::intrinsics::volatile_load(p) }
            }
            pub fn callback(x: Option<*mut Slot>, b: *mut Slot) {
                x.map(|a| unsafe { std::ptr::swap_nonoverlapping(a, b, 1) });
            }
        "#,
        dependencies: &[],
        is_inlined: true,
    };
    let result = Workspace::new().compile(&source, |tcx| {
        duties::check(tcx, &BTreeSet::from([MustFinish::JoinHandle]), false)
            .unwrap()
            .unwrap()
    });
    let losses = result.findings();
    assert!(
        !losses.iter().any(|loss| loss.function.contains("::safe")),
        "{losses:#?}"
    );
    // an inlined library wrapper still reaches the same opaque intrinsic
    assert!(
        losses.iter().any(|loss| loss.function.ends_with("::opaque")
            && loss.reason == LossReason::Unknown(UnknownReason::UnmodeledIntrinsic)),
        "{losses:#?}"
    );
    for (name, operation) in [
        ("trait_call", "get_unchecked"),
        ("intrinsic", "volatile_load"),
        ("callback", "swap_nonoverlapping"),
    ] {
        assert!(
            losses.iter().any(|loss| loss.function.contains(name)
                && loss.operation.ends_with(operation)
                && loss.reason == LossReason::Unknown(UnknownReason::UnsupportedOperation)),
            "{losses:#?}"
        );
    }
}

#[test]
fn inlined_calls_are_reconstructed() {
    let workspace = Workspace::new();
    let source = Source {
        name: "helper",
        package: "helper",
        text: "pub fn grow(v: &mut Vec<u32>) { v.push(1) }",
        dependencies: &[],
        is_inlined: true,
    };
    workspace.compile(&source, |_| ());
    let checked = analyze_with(
        &workspace,
        &marked("#[root] fn draw(v: &mut Vec<u32>) { helper::grow(v) }"),
        &["helper"],
    );
    let root = checked.root("crate::draw");
    root.assert(&[], true, &[]);
    let grow = root.node("helper::grow");
    assert_eq!(
        root.calls("helper::grow", "alloc::vec::Vec::<u32>::push"),
        []
    );
    let push = observations(grow)
        .iter()
        .find(|observation| observation.operation == "alloc::vec::Vec::push");
    assert_eq!(push.unwrap().fact, Fact::MayAllocate, "{}", root.dump());
}

#[test]
fn unresolved_and_unsupported_forms_are_reported() {
    let checked = analyze(&marked(
        r#"
        #![feature(thread_local)]
        #[thread_local] static DIRECT: u32 = 5;
        use std::{arch::asm, cell::Cell, future::Future, pin::Pin, task::{Context, Poll}};
        trait Shade { fn shade(&self) -> u32; }
        unsafe extern "C" { safe fn getpid() -> i32; }
        thread_local! { static LAZY: Cell<String> = Cell::new(String::new()); }
        thread_local! { static CONSTANT: Cell<u32> = const { Cell::new(0) }; }
        async fn ready() -> u32 { 1 }
        #[root] fn pointer(f: fn(u8) -> u8) -> u8 { f(1) }
        #[root] fn pointer_closure(f: fn()) { (|g: fn()| g())(f) }
        #[root] fn dynamic(s: &dyn Shade) -> u32 { s.shade() }
        #[root] fn dynamic_drop(_s: Box<dyn Shade>) {}
        #[root] fn foreign() -> i32 { getpid() }
        #[root] fn assembly() { unsafe { asm!("nop") } }
        #[root] fn spawn() { std::mem::forget(std::thread::spawn(|| ())); }
        #[root] fn poll(cx: &mut Context<'_>) -> bool {
            let mut future = ready();
            matches!(unsafe { Pin::new_unchecked(&mut future) }.poll(cx), Poll::Ready(_))
        }
        #[root] fn lazy_local() { LAZY.with(|_| ()) }
        #[root] fn constant_local() -> u32 { CONSTANT.with(|c| c.get()) }
        #[root] fn direct_local() -> u32 { DIRECT }
        #[root] fn suspended_drop() { drop(async { ready().await }); }
        #[root] fn error_payload(a: std::io::Result<u8>) -> u8 { a.unwrap_or(0) }
        #[root] fn caught() { std::mem::forget(std::panic::catch_unwind(|| ())); }
        #[root] fn opaque() { std::thread::yield_now() }
        #[root] fn sleeping() { std::thread::sleep(std::time::Duration::ZERO) }
        "#,
    ));
    let expected = [
        ("crate::pointer", UnknownReason::FunctionPointer),
        ("crate::pointer_closure", UnknownReason::FunctionPointer),
        ("crate::dynamic", UnknownReason::DynamicDispatch),
        ("crate::dynamic_drop", UnknownReason::DynamicDispatch),
        ("crate::foreign", UnknownReason::RawFfi),
        ("crate::assembly", UnknownReason::InlineAssembly),
        ("crate::spawn", UnknownReason::TaskSpawn),
        ("crate::poll", UnknownReason::Coroutine),
        ("crate::direct_local", UnknownReason::TlsInit),
        ("crate::suspended_drop", UnknownReason::Coroutine),
        ("crate::error_payload", UnknownReason::DynamicDispatch),
        ("crate::opaque", UnknownReason::OpaqueDependency),
        ("crate::sleeping", UnknownReason::OpaqueDependency),
    ];
    for (path, reason) in expected {
        let root = checked.root(path);
        assert_eq!(root.unknowns(), [reason], "{path}\n{}", root.dump());
        assert_eq!(root.services(), [], "{path}");
    }
    checked.root("crate::caught").assert(&[], true, &[]);
    checked.root("crate::lazy_local").assert(&[], true, &[]);
    checked
        .root("crate::constant_local")
        .assert(&[], false, &[]);
    // what is known about an opaque call survives next to what is not
    assert!(checked.root("crate::spawn").may_allocate());
}

#[test]
fn formatting_callbacks_are_not_lost() {
    let checked = analyze(&marked(
        r#"
        use std::{fmt::{self, Arguments, Display, Formatter}, time::Instant};
        struct Stamp;
        impl Display for Stamp {
            fn fmt(&self, _: &mut Formatter<'_>) -> fmt::Result { Instant::now(); Ok(()) }
        }
        #[root] fn user_type() { println!("{Stamp}") }
        #[root] fn generic<T: Display>(value: T) -> String { format!("{value}") }
        #[root] fn concrete() -> String { generic(Stamp) }
        #[root] fn user_string() -> String { format!("{}", &Stamp) }
        #[root] fn received(a: Arguments<'_>) { println!("{a}") }
        #[root] fn forwarded(a: Arguments<'_>) -> String { std::fmt::format(a) }
        #[root] fn swapped(mut a: Arguments<'_>) -> String {
            let mut b = format_args!("x");
            std::mem::swap(&mut a, &mut b);
            std::fmt::format(b)
        }
        #[root] fn dynamic(a: &dyn Display) -> String { format!("{a}") }
        "#,
    ));
    let printed = checked.root("crate::user_type");
    assert_eq!(
        printed.services(),
        [Service::Stdio, Service::Clock],
        "{}",
        printed.dump()
    );
    let string = checked.root("crate::user_string");
    string.assert(&[Service::Clock], true, &[]);
    checked.root("crate::generic<T>").assert(&[], true, &[]);
    checked
        .root("crate::concrete")
        .assert(&[Service::Clock], true, &[]);
    for path in [
        "crate::received",
        "crate::forwarded",
        "crate::swapped",
        "crate::dynamic",
    ] {
        let root = checked.root(path);
        assert!(!root.unknowns().is_empty(), "{path}\n{}", root.dump());
    }
}

#[test]
fn names_alone_never_exempt_or_accuse_a_function() {
    let checked = analyze(&marked(
        r#"
        mod bloodlust {
            pub mod meter {
                pub struct BudgetGuard;
                pub fn enter_budget() -> BudgetGuard { std::time::Instant::now(); BudgetGuard }
                impl Drop for BudgetGuard { fn drop(&mut self) { let _ = std::env::var_os("A"); } }
            }
        }
        mod std_like { pub mod time { pub struct Instant; impl Instant { pub fn now() -> u32 { 1 } } } }
        mod fs { pub fn read(a: &[u8]) -> u8 { a[0] } }
        unsafe extern "Rust" { safe fn __rust_alloc(size: usize, align: usize) -> *mut u8; }
        #[root] fn deceptive() { let _guard = bloodlust::meter::enter_budget(); }
        #[root] fn harmless(a: &[u8]) -> u32 { std_like::time::Instant::now() + fs::read(a) as u32 }
        #[root] fn fake_allocator() { __rust_alloc(1, 1); }
        "#,
    ));
    let deceptive = checked.root("crate::deceptive");
    assert_eq!(
        deceptive.services(),
        [Service::Clock, Service::Env],
        "{}",
        deceptive.dump()
    );
    checked.root("crate::harmless").assert(&[], false, &[]);
    checked
        .root("crate::fake_allocator")
        .assert(&[], false, &[UnknownReason::RawFfi]);
}

#[test]
fn only_the_verified_runtime_artifact_is_reviewed() {
    let fake = r#"
        pub mod __private { pub use crate::meter::enter_budget; }
        pub use crate::meter::Limits;
        mod meter {
            pub struct Limits;
            impl Limits { pub const NONE: Limits = Limits; }
            pub struct BudgetGuard;
            pub fn enter_budget(_: Limits, _: &'static str) -> BudgetGuard {
                std::time::Instant::now();
                BudgetGuard
            }
        }"#;
    let forged = format!(
        r#"
        #![feature(register_tool, custom_inner_attributes)]
        #![register_tool(bloodlust_check)]
        #![bloodlust_check::package("bloodlust")]
        {fake}"#
    );
    let consumer = marked(
        r#"
        extern crate bloodlust as renamed;
        use renamed::{Limits, __private::enter_budget};
        struct Timed;
        impl Drop for Timed { fn drop(&mut self) { let _ = std::env::args_os(); } }
        #[root] fn plain() { let _guard = enter_budget(Limits::NONE, "plain"); }
        #[root] fn destructor() { let _guard = enter_budget(Limits::NONE, "destructor"); let _t = Timed; }
        "#,
    );

    // a missing feature removes other parts, never the reviewed ones
    for features in [
        &["budget"][..],
        &["contract", "budget", "linear", "scratch"],
    ] {
        let workspace = Workspace::new();
        workspace.runtime(features);
        let checked = analyze_with(&workspace, &consumer, &["bloodlust"]);
        let plain = checked.root("crate::plain");
        plain.assert(&[], false, &[]);
        assert_eq!(
            plain.rules(),
            BTreeSet::from(["meter::enter-budget", "meter::budget-guard-drop"])
        );
        assert!(
            checked
                .assumptions
                .contains(&Assumption::MeterInstrumentation)
        );
        assert_eq!(checked.root("crate::destructor").services(), [Service::Env]);
    }

    let workspace = Workspace::new();
    workspace.runtime(&["budget"]);
    // an old record at the same path must not grant a replacement crate an exemption
    let path = workspace.metadata("bloodlust");
    workspace.dependency("bloodlust", "impostor", fake);
    assert!(!runtime::verified([&path].into_iter()));
    analyze_with(&workspace, &consumer, &["bloodlust"])
        .root("crate::plain")
        .assert(&[Service::Clock], false, &[]);

    for (package, text) in [
        ("impostor", fake),
        ("impostor", &forged),
        ("bloodlust", fake),
    ] {
        let workspace = Workspace::new();
        workspace.dependency("bloodlust", package, text);
        analyze_with(&workspace, &consumer, &["bloodlust"])
            .root("crate::plain")
            .assert(&[Service::Clock], false, &[]);
    }
}

#[test]
fn substituted_dependencies_never_exempt_unchanged_runtime_sources() {
    let workspace = Workspace::new();
    let macros = format!(
        "--extern=bloodlust_macros={}",
        workspace.attribute().display()
    );
    workspace.dependency(
        "replacement",
        "replacement",
        r#"
        #![no_std]
        extern crate std as real;
        pub use real::*;
        pub mod thread {
            pub use real::thread::*;
            pub fn panicking() -> bool {
                let _ = real::fs::write("unexpected", "x");
                real::thread::panicking()
            }
        }
    "#,
    );
    let metadata = workspace.metadata("bloodlust");
    for alias in ["std", "core", "alloc", "extra"] {
        let flags = [
            "--edition=2024".into(),
            macros.clone(),
            format!(
                "--extern={alias}={}",
                workspace.metadata("replacement").display()
            ),
        ];
        workspace.unreviewed_runtime(&flags);
        assert!(!runtime::verified([&metadata].into_iter()), "{alias}");
        if alias == "std" {
            let consumer = marked(
                r#"
                use bloodlust::{Limits, __private::enter_budget};
                #[root] fn quiet() { let _guard = enter_budget(Limits::NONE, "quiet"); }
            "#,
            );
            let checked = analyze_with(&workspace, &consumer, &["bloodlust"]);
            let quiet = checked.root("crate::quiet");
            assert!(quiet.services().contains(&Service::Fs), "{}", quiet.dump());
            assert!(
                !checked
                    .assumptions
                    .contains(&Assumption::MeterInstrumentation)
            );
        }
    }
}

#[test]
fn unchanged_runtime_requires_the_reviewed_edition_and_a_procedural_macro() {
    let workspace = Workspace::new();
    let macros = format!(
        "--extern=bloodlust_macros={}",
        workspace.attribute().display()
    );
    let metadata = workspace.metadata("bloodlust");
    workspace.unreviewed_runtime(&["--edition=2021".into(), macros.clone()]);
    assert!(!runtime::verified([&metadata].into_iter()));
    workspace.unreviewed_runtime(&["--edition=2024".into(), macros, "--cfg=test".into()]);
    assert!(!runtime::verified([&metadata].into_iter()));

    workspace.dependency(
        "bloodlust_macros",
        "bloodlust-macros",
        "pub fn contract() {}",
    );
    let library = workspace.metadata("bloodlust_macros");
    workspace.unreviewed_runtime(&[
        "--edition=2024".into(),
        format!("--extern=bloodlust_macros={}", library.display()),
    ]);
    assert!(!runtime::verified([&metadata].into_iter()));
}

#[test]
fn runtime_candidates_require_the_exact_cargo_package_and_version() {
    let options = UnitOptions::parse(&[
        "--target=x86_64-unknown-linux-gnu".into(),
        "--crate-name=bloodlust".into(),
        "--crate-type=lib".into(),
    ])
    .unwrap();
    let version = env!("CARGO_PKG_VERSION");
    for (name, version, expected) in [
        ("bloodlust", Some(version), true),
        ("bloodlust", Some("9.9.9"), false),
        ("bloodlust", None, false),
        ("other", Some(version), false),
    ] {
        let cargo = CargoUnit {
            bin_name: None,
            directory: None,
            package: Some(name.into()),
            version: version.map(str::to_owned),
            is_primary: false,
        };
        let request = request(TargetKind::Lib, PathBuf::from("/run/report.json"));
        let unit = Unit::classify(&options, &cargo, Requests::One(Box::new(request))).unwrap();
        assert_eq!(
            matches!(
                unit,
                Unit::Target {
                    runtime: Some(_),
                    ..
                }
            ),
            expected,
            "{cargo:?}"
        );
    }
}

#[test]
fn an_exhausted_limit_never_looks_complete() {
    let text = marked(
        "fn a() { b(); c() } fn b() { c() } fn c() { std::time::Instant::now(); }
        #[root] fn draw() { a() }",
    );
    let source = Source {
        name: "sample",
        package: "sample",
        text: &text,
        dependencies: &[],
        is_inlined: false,
    };
    let limits = [(1, 100), (2, 100), (3, 100), (4, 100), (100, 1), (100, 3)];
    for (instances, edges) in limits {
        let limits = ExpansionLimits { instances, edges };
        let checked = try_analyze_in(&Workspace::new(), &source, limits).unwrap();
        let root = checked.root("crate::draw");
        assert_eq!(
            root.unknowns(),
            [UnknownReason::ExpansionCap],
            "{}",
            root.dump()
        );
    }
    let checked = try_analyze_in(&Workspace::new(), &source, ExpansionLimits::DEFAULT).unwrap();
    checked
        .root("crate::draw")
        .assert(&[Service::Clock], false, &[]);
}

#[test]
fn caller_code_inside_library_calls_is_followed() {
    let checked = analyze(&marked(
        r#"
        #![feature(allocator_api)]
        use std::{alloc::{AllocError, Allocator, Layout}, mem::ManuallyDrop, ptr::NonNull, time::Instant};
        struct Timed;
        impl Drop for Timed { fn drop(&mut self) { Instant::now(); } }
        struct Copied;
        impl Clone for Copied { fn clone(&self) -> Self { Instant::now(); Copied } }
        struct Arena;
        unsafe impl Allocator for Arena {
            fn allocate(&self, _: Layout) -> Result<NonNull<[u8]>, AllocError> { Instant::now(); Err(AllocError) }
            unsafe fn deallocate(&self, _: NonNull<u8>, _: Layout) {}
        }
        const CONSTANT: Timed = Timed;
        #[root] fn clone_vector(v: &Vec<Copied>) -> Vec<Copied> { v.clone() }
        #[root] fn clone_slice(v: &mut [Copied], w: &[Copied]) { v.clone_from_slice(w) }
        #[root] fn comparator(v: &mut [u32]) { v.sort_by(|a, b| { Instant::now(); a.cmp(b) }) }
        #[root] fn adapter(v: &mut Vec<u32>, a: &[u32]) { v.extend(a.iter().inspect(|_| { Instant::now(); })) }
        #[root] fn fallback(a: Option<Instant>) -> Instant { a.unwrap_or_else(Instant::now) }
        #[root] fn allocator(v: &mut Vec<u32, Arena>) { v.push(1) }
        #[root] fn explicit_drop(p: &mut ManuallyDrop<Timed>) { unsafe { ManuallyDrop::drop(p) } }
        #[root] fn boxed_slice(_t: Box<[Timed]>) {}
        #[root] fn dropped_constant() { let _x = CONSTANT; }
        "#,
    ));
    for path in checked.paths() {
        let root = checked.root(path);
        assert_eq!(root.services(), [Service::Clock], "{path}\n{}", root.dump());
        assert_eq!(root.unknowns(), [], "{path}\n{}", root.dump());
    }
    assert_eq!(checked.paths().len(), 9);
}

#[test]
fn a_descriptor_without_a_known_owner_is_unknown() {
    let checked = analyze(&marked(
        r#"
        use std::{fs::File, io::{PipeReader, PipeWriter}, net::TcpStream, os::fd::{IntoRawFd, OwnedFd}, process::Stdio};
        #[root] fn descriptor(_a: OwnedFd) {}
        #[root] fn nested(_a: Vec<Option<OwnedFd>>) {}
        #[root] fn former_file(a: File) { drop(OwnedFd::from(a)) }
        #[root] fn former_socket(a: TcpStream) { let _a: OwnedFd = a.into(); }
        #[root] fn reader(_a: PipeReader) {}
        #[root] fn writer(_a: PipeWriter) {}
        #[root] fn redirection(_a: Stdio) {}
        #[root] fn kept(a: OwnedFd) -> OwnedFd { a }
        #[root] fn released(a: File) -> i32 { OwnedFd::from(a).into_raw_fd() }
        "#,
    ));
    assert_eq!(checked.paths().len(), 9);
    for path in checked.paths() {
        let expected: &[UnknownReason] = match path {
            "crate::kept" | "crate::released" => &[],
            _ => &[UnknownReason::RawFfi],
        };
        checked.root(path).assert(&[], false, expected);
    }
}

#[test]
fn a_new_owner_does_not_decide_the_service_of_a_descriptor() {
    let checked = analyze(&marked(
        r#"
        use std::{fs::File, io::{self, Write}, net::{TcpStream, UdpSocket}, process::ChildStdin,
            os::{fd::{FromRawFd, IntoRawFd, OwnedFd}, unix::net::UnixStream}};
        #[root] fn fs_from_socket(a: TcpStream) -> File { OwnedFd::from(a).into() }
        #[root] fn fs_closed(a: OwnedFd) { drop(File::from(a)) }
        #[root] fn fs_written(a: TcpStream, b: &[u8]) -> io::Result<()> { File::from(OwnedFd::from(a)).write_all(b) }
        #[root] fn fs_raw(a: TcpStream) -> File { unsafe { File::from_raw_fd(a.into_raw_fd()) } }
        #[root] fn net_stream(a: OwnedFd) -> TcpStream { a.into() }
        #[root] fn net_socket(a: OwnedFd) -> UdpSocket { a.into() }
        #[root] fn net_unix(a: OwnedFd) -> UnixStream { a.into() }
        #[root] fn process_pipe(a: OwnedFd) -> ChildStdin { a.into() }
        #[root] fn kept(a: File) -> File { File::from(a) }
        "#,
    ));
    assert_eq!(checked.paths().len(), 9);
    for path in checked.paths() {
        let expected: &[UnknownReason] = match path {
            "crate::kept" => &[],
            _ => &[UnknownReason::RawFfi],
        };
        let root = checked.root(path);
        assert_eq!(root.unknowns(), expected, "{path}\n{}", root.dump());
    }
}

#[test]
fn a_known_owner_states_exactly_the_service_of_its_descriptor() {
    let checked = analyze(&marked(
        r#"
        use std::{fs::File, io::{BufReader, StdoutLock}, net::*, os::unix::net::{UnixDatagram, UnixListener, UnixStream},
            process::{Child, ChildStderr, ChildStdin, ChildStdout}, sync::Arc};
        #[root] fn fs_file(_a: File) {}
        #[root] fn fs_nested(_a: Vec<Option<File>>, _b: Arc<File>, _c: BufReader<File>) {}
        #[root] fn net_tcp(_a: TcpStream, _b: TcpListener) {}
        #[root] fn net_udp(_a: UdpSocket) {}
        #[root] fn net_unix(_a: UnixStream, _b: UnixListener, _c: UnixDatagram) {}
        #[root] fn stdio_lock(_a: StdoutLock<'_>) {}
        #[root] fn process_pipes(_a: ChildStdin, _b: ChildStdout, _c: ChildStderr) {}
        #[root] fn process_child(_a: Child) {}
        "#,
    ));
    assert_eq!(checked.paths().len(), 8);
    for path in checked.paths() {
        let name = path.strip_prefix("crate::").unwrap();
        let service = name.split('_').next().unwrap().parse::<Service>().unwrap();
        checked.root(path).assert(&[service], false, &[]);
    }
}

#[test]
fn only_intrinsics_of_the_library_are_reviewed() {
    let checked = analyze(&marked(
        r#"
        #![feature(intrinsics, likely_unlikely)]
        mod own {
            #[rustc_intrinsic] pub fn cold_path() { std::time::Instant::now(); }
        }
        #[root] fn library(a: bool) -> bool { std::hint::likely(a) }
        #[root] fn imitation() { own::cold_path() }
        "#,
    ));
    checked.root("crate::library").assert(&[], false, &[]);
    checked
        .root("crate::imitation")
        .assert(&[], false, &[UnknownReason::UnmodeledIntrinsic]);
}

#[test]
fn recursion_terminates() {
    let checked = analyze(&marked(
        "fn even(n: u32) -> bool { n == 0 || odd(n - 1) }
        fn odd(n: u32) -> bool { n != 0 && even(n - 1) }
        #[root] fn draw() -> bool { even(4) }",
    ));
    checked.root("crate::draw").assert(&[], false, &[]);
    assert_eq!(checked.graph.nodes().len(), 3);
}

#[test]
fn features_come_from_the_compiler_configuration() {
    let workspace = Workspace::new();
    let source = Source {
        name: "sample",
        package: "sample",
        text: "",
        dependencies: &[],
        is_inlined: false,
    };
    let features = workspace.compile(&source, |tcx| {
        super::observed_features(tcx).map_err(|error| error.to_string())
    });

    assert_eq!(features.unwrap().iter().count(), 0);
}

fn request(kind: TargetKind, report_path: PathBuf) -> DriverRequest {
    DriverRequest {
        run_id: "run-1".parse().unwrap(),
        report_path,
        package: "frame-demo".parse().unwrap(),
        target: Target {
            kind,
            name: "frame-demo".parse().unwrap(),
        },
        host: "x86_64-unknown-linux-gnu".parse().unwrap(),
        profile: Profile::Dev,
        task: DriverTask::Check {
            must_finish: BTreeSet::new(),
            can_receive_duty: false,
            program_part: None,
        },
    }
}

#[test]
fn only_the_requested_unit_is_selected() {
    const HOST: &str = "--target=x86_64-unknown-linux-gnu";
    #[derive(Debug, PartialEq)]
    enum Kind {
        Forward,
        Dependency,
        Selected,
    }

    let classify = |args: &str, package: &str, is_primary: bool| {
        let args = args.split(' ').map(OsString::from).collect::<Vec<_>>();
        let options = UnitOptions::parse(&args).unwrap();
        let cargo = CargoUnit {
            bin_name: None,
            directory: None,
            package: Some(package.to_owned()),
            version: None,
            is_primary,
        };
        let request = request(TargetKind::Bin, PathBuf::from("/run/report.json"));
        match Unit::classify(&options, &cargo, Requests::One(Box::new(request))).unwrap() {
            Unit::Forward => Kind::Forward,
            Unit::Target {
                request: Some(_),
                runtime: None,
            } => Kind::Selected,
            Unit::Target {
                request: None,
                runtime: None,
            } => Kind::Dependency,
            Unit::Target {
                runtime: Some(_), ..
            } => panic!("unexpected runtime"),
        }
    };
    let unit = "--crate-name frame_demo --crate-type bin";
    let split = "--crate-name frame_demo --crate-type bin --target x86_64-unknown-linux-gnu";
    let cases = [
        ("-vV".to_owned(), "frame-demo", true, Kind::Forward),
        (
            format!("- --crate-name ___ --print=file-names {HOST}"),
            "frame-demo",
            true,
            Kind::Forward,
        ),
        (
            format!("- --print cfg {HOST}"),
            "frame-demo",
            true,
            Kind::Forward,
        ),
        (unit.to_owned(), "frame-demo", true, Kind::Forward),
        (
            format!("{unit} --emit=metadata"),
            "frame-demo",
            true,
            Kind::Forward,
        ),
        (
            format!("{unit} --target=wasm32-unknown-unknown"),
            "frame-demo",
            true,
            Kind::Forward,
        ),
        (format!("{unit} {HOST}"), "frame-demo", true, Kind::Selected),
        (split.to_owned(), "frame-demo", true, Kind::Selected),
        (
            format!("{unit} {HOST}"),
            "frame-demo",
            false,
            Kind::Dependency,
        ),
        (format!("{unit} {HOST}"), "other", true, Kind::Dependency),
        (
            format!("{unit} {HOST} --test"),
            "frame-demo",
            true,
            Kind::Dependency,
        ),
        (
            format!("--crate-name frame_demo --crate-type lib {HOST}"),
            "frame-demo",
            true,
            Kind::Dependency,
        ),
        (
            format!("--crate-name other --crate-type bin {HOST}"),
            "frame-demo",
            true,
            Kind::Dependency,
        ),
    ];
    for (args, package, is_primary, expected) in cases {
        assert_eq!(classify(&args, package, is_primary), expected, "{args}");
    }

    let options = UnitOptions::parse(&[OsString::from(HOST)]).unwrap();
    assert!(Unit::classify(&options, &CargoUnit::default(), Requests::Many(Vec::new())).is_err());
}

#[test]
fn a_library_of_a_program_is_found_by_its_directory() {
    let args = "--crate-name frame_demo --crate-type lib --target=x86_64-unknown-linux-gnu";
    let args = args.split(' ').map(OsString::from).collect::<Vec<_>>();
    let options = UnitOptions::parse(&args).unwrap();
    let is_selected = |directory: &str, is_primary| {
        let cargo = CargoUnit {
            package: Some("frame-demo".to_owned()),
            directory: Some(directory.into()),
            is_primary,
            ..CargoUnit::default()
        };
        let request = DriverRequest {
            task: DriverTask::Check {
                must_finish: BTreeSet::new(),
                can_receive_duty: false,
                program_part: Some(ProgramPart {
                    directory: "/work/frame-demo".into(),
                    sources_path: "/run/sources.json".into(),
                }),
            },
            ..request(TargetKind::Lib, "/run/report.json".into())
        };
        let requests = Requests::One(Box::new(request));
        let unit = Unit::classify(&options, &cargo, requests).unwrap();
        matches!(
            unit,
            Unit::Target {
                request: Some(_),
                ..
            }
        )
    };

    assert!(is_selected("/work/frame-demo", false));
    // another package can have the same name, even the one that Cargo was asked for
    assert!(!is_selected("/work/vendor/frame-demo", false));
    assert!(!is_selected("/work/vendor/frame-demo", true));
}

#[test]
fn forwarded_units_never_receive_markers_or_crate_attributes() {
    let invocation = Invocation {
        rustc: OsString::from("/pin/rustc"),
        args: vec![OsString::from("--crate-name=frame_demo")],
    };
    let request = |command: &Command| {
        let mut envs = command.get_envs();
        let (_, value) = envs.find(|(name, _)| *name == "BLOODLUST_EMIT_MARKERS")?;
        Some(value.map(ToOwned::to_owned))
    };

    // the inherited value is removed, not merely left alone
    let host = invocation.command();
    assert!(host.get_args().eq(["--crate-name=frame_demo"]));
    assert_eq!(request(&host), Some(None));
}

#[test]
fn a_second_report_is_refused() {
    let workspace = Workspace::new();
    let path = workspace.0.join("report.json");
    let request = request(TargetKind::Lib, path.clone());
    let build = BuildIdentity {
        run_id: request.run_id,
        package: request.package,
        target: request.target,
        compiler_commit: "4fe83d837d4fb63f0c49e9bf5c74ea07cb8ced25".parse().unwrap(),
        host: request.host,
        features: FeatureSet::default(),
        profile: request.profile,
    };
    let size = GraphSize::default();
    let report = DriverReport::new(build, Vec::new(), BTreeSet::new(), size, None).unwrap();

    super::write_new(&path, &report).unwrap();
    let written = fs::read(&path).unwrap();
    assert_eq!(
        serde_json::from_slice::<DriverReport>(&written).unwrap(),
        report
    );
    let error = super::write_new(&path, &report).unwrap_err();
    assert!(error.to_string().starts_with("cannot create the report"));
    assert_eq!(fs::read(&path).unwrap(), written);
}

/// Fixed storage behind a shared reference, which never asks anyone else for memory
const FIXED: &str = r#"
    use std::{alloc::{AllocError, Allocator, Global, Layout, System}, cell::{Cell, UnsafeCell}, mem::MaybeUninit, ptr::NonNull};
    struct Fixed<const N: usize> { bytes: UnsafeCell<[MaybeUninit<u8>; N]>, used: Cell<usize> }
    impl<const N: usize> Fixed<N> {
        fn take(&self, layout: Layout) -> Option<NonNull<[u8]>> {
            let base = self.bytes.get().cast::<u8>();
            let free = base as usize + self.used.get();
            let start = free.checked_add(layout.align() - 1)? & !(layout.align() - 1);
            let end = (start - base as usize).checked_add(layout.size())?;
            if end > N { return None; }
            self.used.set(end);
            let start = NonNull::new(base.wrapping_add(end - layout.size()))?;
            Some(NonNull::slice_from_raw_parts(start, layout.size()))
        }
    }
    unsafe impl<const N: usize> Allocator for Fixed<N> {
        fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> { self.take(layout).ok_or(AllocError) }
        unsafe fn deallocate(&self, _: NonNull<u8>, _: Layout) {}
    }
    type Bump<'a> = &'a Fixed<256>;
"#;

/// Allocators that look like [`FIXED`] until one of their methods runs
///
/// `leaky!` overrides a single method of an allocator that otherwise only uses fixed storage
const LEAKY: &str = r#"
    use std::time::Instant;
    macro_rules! leaky {
        ($name:ident, $($method:tt)*) => {
            struct $name<'a>(Bump<'a>);
            unsafe impl Allocator for $name<'_> {
                fn allocate(&self, l: Layout) -> Result<NonNull<[u8]>, AllocError> { self.0.allocate(l) }
                unsafe fn deallocate(&self, p: NonNull<u8>, l: Layout) { unsafe { self.0.deallocate(p, l) } }
                $($method)*
            }
        };
    }
    struct ToGlobal<'a>(Bump<'a>);
    unsafe impl Allocator for ToGlobal<'_> {
        fn allocate(&self, l: Layout) -> Result<NonNull<[u8]>, AllocError> { self.0.allocate(l).or_else(|_| Global.allocate(l)) }
        unsafe fn deallocate(&self, p: NonNull<u8>, l: Layout) { unsafe { Global.deallocate(p, l) } }
    }
    struct ToSystem<'a>(Bump<'a>);
    unsafe impl Allocator for ToSystem<'_> {
        fn allocate(&self, l: Layout) -> Result<NonNull<[u8]>, AllocError> { self.0.allocate(l).or_else(|_| System.allocate(l)) }
        unsafe fn deallocate(&self, p: NonNull<u8>, l: Layout) { unsafe { System.deallocate(p, l) } }
    }
    struct Timed<'a>(Bump<'a>);
    unsafe impl Allocator for Timed<'_> {
        fn allocate(&self, l: Layout) -> Result<NonNull<[u8]>, AllocError> { Instant::now(); self.0.allocate(l) }
        unsafe fn deallocate(&self, _: NonNull<u8>, _: Layout) {}
    }
    unsafe extern "C" { fn take(size: usize, align: usize) -> *mut u8; }
    struct Foreign;
    unsafe impl Allocator for Foreign {
        fn allocate(&self, l: Layout) -> Result<NonNull<[u8]>, AllocError> {
            let start = NonNull::new(unsafe { take(l.size(), l.align()) }).ok_or(AllocError)?;
            Ok(NonNull::slice_from_raw_parts(start, l.size()))
        }
        unsafe fn deallocate(&self, _: NonNull<u8>, _: Layout) {}
    }
"#;

/// Every operation of `Vec` and `Box` that a program on fixed storage uses
///
/// `ALLOC` is the allocator type. The operations in the first group can ask it for storage
const OPERATIONS: &str = r#"
    #[root] fn with_capacity_in(a: ALLOC) { let _v = Vec::<u32, _>::with_capacity_in(4, a); }
    #[root] fn push(v: &mut Vec<u32, ALLOC>) { v.push(1) }
    #[root] fn extend(v: &mut Vec<u32, ALLOC>, s: &[u32]) { v.extend(s.iter().map(|x| x + 1)) }
    #[root] fn extend_filtered(v: &mut Vec<u32, ALLOC>, s: &[u32]) { v.extend(s.iter().filter(|x| **x > 1)) }
    #[root] fn extend_from_slice(v: &mut Vec<u32, ALLOC>, s: &[u32]) { v.extend_from_slice(s) }
    #[root] fn extend_from_within(v: &mut Vec<u32, ALLOC>) { v.extend_from_within(..1) }
    #[root] fn append(v: &mut Vec<u32, ALLOC>, w: &mut Vec<u32, ALLOC>) { v.append(w) }
    #[root] fn reserve(v: &mut Vec<u32, ALLOC>) { v.reserve(1) }
    #[root] fn reserve_exact(v: &mut Vec<u32, ALLOC>) { v.reserve_exact(1) }
    #[root] fn try_reserve(v: &mut Vec<u32, ALLOC>) -> bool { v.try_reserve(1).is_ok() }
    #[root] fn try_reserve_exact(v: &mut Vec<u32, ALLOC>) -> bool { v.try_reserve_exact(1).is_ok() }
    #[root] fn insert(v: &mut Vec<u32, ALLOC>) { v.insert(0, 1) }
    #[root] fn resize(v: &mut Vec<u32, ALLOC>) { v.resize(4, 0) }
    #[root] fn resize_with(v: &mut Vec<u32, ALLOC>) { v.resize_with(4, || 7) }
    #[root] fn box_new_in(a: ALLOC) { let _b = Box::new_in(7_u32, a); }
    #[root] fn write(v: &mut Vec<u8, ALLOC>, s: &[u8]) -> std::io::Result<usize> { std::io::Write::write(v, s) }
"#;

/// Operations of `Vec` and `Box` that never ask an allocator for more storage
const SETTLED: &str = r#"
    #[root] fn new_in(a: ALLOC) { let _v = Vec::<u32, _>::new_in(a); }
    #[root] fn shrink(v: &mut Vec<u32, ALLOC>) { v.shrink_to_fit() }
    #[root] fn into_boxed_slice(v: Vec<u32, ALLOC>) -> Box<[u32], ALLOC> { v.into_boxed_slice() }
    #[root] fn into_vec(b: Box<[u32], ALLOC>) -> Vec<u32, ALLOC> { b.into_vec() }
    #[root] fn pop(v: &mut Vec<u32, ALLOC>) -> Option<u32> { v.pop() }
    #[root] fn truncate(v: &mut Vec<u32, ALLOC>) { v.truncate(1) }
    #[root] fn clear(v: &mut Vec<u32, ALLOC>) { v.clear() }
    #[root] fn remove(v: &mut Vec<u32, ALLOC>) -> u32 { v.remove(0) + v.swap_remove(0) }
    #[root] fn retain(v: &mut Vec<u32, ALLOC>) { v.retain(|x| *x > 1) }
    #[root] fn dedup(v: &mut Vec<u32, ALLOC>) { v.dedup() }
    #[root] fn iterate(v: &mut Vec<u32, ALLOC>) -> u32 { for x in v.iter_mut() { *x += 1 } v.iter().sum() }
    #[root] fn into_iter(v: Vec<u32, ALLOC>) -> u32 { v.into_iter().rev().sum() }
    #[root] fn sort_unstable(v: &mut Vec<u32, ALLOC>) { v.sort_unstable() }
    #[root] fn sort_unstable_by_key(v: &mut Vec<u32, ALLOC>) { v.sort_unstable_by_key(|x| !*x) }
    #[root] fn search(v: &Vec<u32, ALLOC>) -> bool { v.binary_search(&3).is_ok() || v.contains(&4) }
    #[root] fn compare(v: &Vec<u32, ALLOC>, w: &Vec<u32, ALLOC>) -> bool { v == w || v < w }
    #[root] fn spare(v: &mut Vec<u32, ALLOC>) { if let [slot, ..] = v.spare_capacity_mut() { slot.write(7); let n = v.len(); unsafe { v.set_len(n + 1) } } }
    #[root] fn drop_vec(_v: Vec<u32, ALLOC>) {}
    #[root] fn drop_box(_b: Box<u32, ALLOC>) {}
    #[root] fn drop_nested(_v: Vec<Box<u32, ALLOC>, ALLOC>) {}
    #[root] fn unbox(b: Box<u32, ALLOC>) -> u32 { *b }
"#;

/// Operations that copy the allocator, or that need an unstable feature for any but the heap
const COPIES: &str = r#"
    #[root] fn clone(v: &Vec<u32, ALLOC>) -> Vec<u32, ALLOC> { v.clone() }
    #[root] fn clone_box(b: &Box<u32, ALLOC>) -> Box<u32, ALLOC> { b.clone() }
    #[root] fn split_off(v: &mut Vec<u32, ALLOC>) -> Vec<u32, ALLOC> { v.split_off(1) }
    #[root] fn drain(v: &mut Vec<u32, ALLOC>) -> u32 { v.drain(..1).sum() }
    #[root] fn array(a: ALLOC) { let mut v = Vec::new_in(a); v.extend([1, 2, 3]); }
"#;

/// Operations that end the program without storage, because they cannot return an error
const CAN_ABORT: &[&str] = &[
    "with_capacity_in",
    "push",
    "extend",
    "extend_filtered",
    "extend_from_slice",
    "extend_from_within",
    "append",
    "reserve",
    "reserve_exact",
    "insert",
    "resize",
    "resize_with",
    "box_new_in",
    "write",
    "shrink",
    "into_boxed_slice",
    "clone",
    "clone_box",
    "split_off",
    "array",
];

/// Allocator without a size, whose storage is a static
const HANDLE: &str = r#"
    struct Storage(UnsafeCell<[MaybeUninit<u8>; 64]>);
    unsafe impl Sync for Storage {}
    static STORAGE: Storage = Storage(UnsafeCell::new([MaybeUninit::uninit(); 64]));
    #[derive(Clone, Copy)] struct Handle;
    unsafe impl Allocator for Handle {
        fn allocate(&self, l: Layout) -> Result<NonNull<[u8]>, AllocError> {
            if l.size() > 64 || l.align() > 1 { return Err(AllocError); }
            NonNull::new(STORAGE.0.get().cast()).map(|p| NonNull::slice_from_raw_parts(p, l.size())).ok_or(AllocError)
        }
        unsafe fn deallocate(&self, _: NonNull<u8>, _: Layout) {}
    }
    impl std::alloc::AllocatorNightly for Handle {}
"#;

/// Puts an allocator into every operation, with one lifetime that all of its values share
fn on(operations: &str, allocator: &str) -> String {
    let allocator = allocator.replace("'_", "'a").replace('&', "&'a ");
    let mut text = String::new();
    for line in operations.lines() {
        let line = if line.contains("ALLOC") && allocator.contains("'a") {
            line.replacen('(', "<'a>(", 1)
        } else {
            line.to_owned()
        };
        text.push_str(&line.replace("ALLOC", &allocator));
        text.push('\n');
    }

    text
}

#[test]
fn fixed_storage_is_no_heap_storage() {
    for allocator in ["Bump<'_>", "Handle"] {
        let operations = on(&[OPERATIONS, SETTLED].concat(), allocator);
        let copies = on(COPIES, allocator);
        let checked = analyze(&marked(&format!(
            "#![feature(allocator_ext)]\n{FIXED}{HANDLE}{operations}{copies}"
        )));
        for path in checked.paths() {
            let root = checked.root(path);
            root.assert(&[], false, &[]);
            let name = path.strip_prefix("crate::").unwrap();
            assert_eq!(root.may_exhaust(), CAN_ABORT.contains(&name), "{path}");
        }
        assert_eq!(checked.paths().len(), 42);
    }
}

#[test]
fn hidden_sources_behind_an_allocator_are_found() {
    let check = |allocator: &str| {
        let text = marked(&format!("{FIXED}{LEAKY}{}", on(OPERATIONS, allocator)));
        analyze(&text)
    };
    let assert_all = |allocator, services: &[Service], may_allocate, unknowns: &[_]| {
        let checked = check(allocator);
        for path in checked.paths() {
            checked.root(path).assert(services, may_allocate, unknowns);
        }
        assert_eq!(checked.paths().len(), 16);
    };

    for allocator in ["ToGlobal<'_>", "ToSystem<'_>", "&ToGlobal<'_>", "&Global"] {
        assert_all(allocator, &[], true, &[]);
    }
    assert_all("Timed<'_>", &[Service::Clock], false, &[]);
    assert_all("&&Timed<'_>", &[Service::Clock], false, &[]);
    assert_all(
        "&dyn Allocator",
        &[],
        false,
        &[UnknownReason::DynamicDispatch],
    );
    assert_all("Foreign", &[], false, &[UnknownReason::RawFfi]);
}

#[test]
fn heap_storage_next_to_fixed_storage_is_found() {
    let checked = analyze(&marked(&format!(
        r#"#![feature(allocator_ext)]
        {FIXED}
        #[root] fn sort(v: &mut Vec<u32, Bump<'_>>) {{ v.sort() }}
        #[root] fn sort_by_cached_key(v: &mut Vec<u32, Bump<'_>>) {{ v.sort_by_cached_key(|x| !*x) }}
        #[root] fn to_vec(v: &Vec<u32, Bump<'_>>) -> Vec<u32> {{ v.to_vec() }}
        #[root] fn collect(v: Vec<u32, Bump<'_>>) -> Vec<u32> {{ v.into_iter().collect() }}
        #[root] fn boxed(v: &mut Vec<Box<u32>, Bump<'_>>) {{ v.push(Box::new(1)) }}
        #[root] fn splice(v: &mut Vec<u32, Bump<'_>>, w: &[u32]) {{ v.splice(..1, w.iter().filter(|x| **x > 1).copied()); }}
        "#
    )));
    for path in checked.paths() {
        checked.root(path).assert(&[], true, &[]);
    }
    assert_eq!(checked.paths().len(), 6);
}

#[test]
fn every_method_of_an_allocator_is_followed() {
    let checked = analyze(&marked(&format!(
        r#"{FIXED}{LEAKY}
        leaky!(Grow, unsafe fn grow(&self, p: NonNull<u8>, o: Layout, n: Layout) -> Result<NonNull<[u8]>, AllocError> {{ Instant::now(); unsafe {{ self.0.grow(p, o, n) }} }});
        leaky!(Shrink, unsafe fn shrink(&self, p: NonNull<u8>, o: Layout, n: Layout) -> Result<NonNull<[u8]>, AllocError> {{ Instant::now(); unsafe {{ self.0.shrink(p, o, n) }} }});
        leaky!(Zeroed, fn allocate_zeroed(&self, l: Layout) -> Result<NonNull<[u8]>, AllocError> {{ Instant::now(); self.0.allocate_zeroed(l) }});
        leaky!(Dropped,);
        impl Drop for Dropped<'_> {{ fn drop(&mut self) {{ Instant::now(); }} }}
        leaky!(Cloned,);
        impl Clone for Cloned<'_> {{ fn clone(&self) -> Self {{ Instant::now(); Cloned(self.0) }} }}
        struct Freed<'a>(Bump<'a>);
        unsafe impl Allocator for Freed<'_> {{
            fn allocate(&self, l: Layout) -> Result<NonNull<[u8]>, AllocError> {{ self.0.allocate(l) }}
            unsafe fn deallocate(&self, _: NonNull<u8>, _: Layout) {{ Instant::now(); }}
        }}
        struct Sample; impl Drop for Sample {{ fn drop(&mut self) {{ Instant::now(); }} }}
        #[root] fn grow(v: &mut Vec<u32, Grow<'_>>) {{ v.push(1) }}
        #[root] fn shrink(v: &mut Vec<u32, Shrink<'_>>) {{ v.shrink_to_fit() }}
        #[root] fn zeroed(a: &Zeroed<'_>) -> bool {{ a.allocate_zeroed(Layout::new::<u32>()).is_ok() }}
        #[root] fn dropped(v: Vec<u32, Dropped<'_>>) {{}}
        #[root] fn dropped_iterator(v: Vec<u32, Dropped<'_>>) -> u32 {{ v.into_iter().sum() }}
        #[root] fn dropped_box(b: Box<u32, Dropped<'_>>) {{}}
        #[root] fn cloned<'a>(v: &Vec<u32, Cloned<'a>>) -> Vec<u32, Cloned<'a>> {{ v.clone() }}
        #[root] fn cloned_box<'a>(b: &Box<u32, Cloned<'a>>) -> Box<u32, Cloned<'a>> {{ b.clone() }}
        #[root] fn freed(v: Vec<u32, Freed<'_>>) {{}}
        #[root] fn freed_box(b: Box<u32, Freed<'_>>) {{}}
        #[root] fn element(v: Vec<Sample, Bump<'_>>) {{}}
        #[root] fn cleared(v: &mut Vec<Sample, Bump<'_>>) {{ v.clear() }}
        #[root] fn boxed_element(b: Box<Sample, Bump<'_>>) {{}}
        #[root] fn untouched(v: &mut Vec<u32, Shrink<'_>>) {{ v.push(1) }}
        "#
    )));
    let (untouched, found) = checked
        .paths()
        .into_iter()
        .partition::<Vec<_>, _>(|path| *path == "crate::untouched");
    for path in &found {
        checked.root(path).assert(&[Service::Clock], false, &[]);
    }
    assert_eq!(found.len(), 13);
    checked.root(untouched[0]).assert(&[], false, &[]);
}

#[test]
fn a_name_does_not_make_an_allocator_the_heap() {
    let checked = analyze(&marked(
        r#"
        mod alloc { pub mod alloc {
            pub trait Allocator {}
            #[derive(Clone, Copy)] pub struct Global;
            unsafe impl std::alloc::Allocator for Global {
                fn allocate(&self, _: std::alloc::Layout) -> Result<std::ptr::NonNull<[u8]>, std::alloc::AllocError> { Err(std::alloc::AllocError) }
                unsafe fn deallocate(&self, _: std::ptr::NonNull<u8>, _: std::alloc::Layout) {}
            }
        } }
        use std::alloc::Global as Fixed;
        type Fake = crate::alloc::alloc::Global;
        #[root] fn fake(v: &mut Vec<u32, Fake>) { v.push(1) }
        #[root] fn fake_box() { let _b = Box::new_in(1, crate::alloc::alloc::Global); }
        #[root] fn renamed(v: &mut Vec<u32, Fixed>) { v.push(1) }
        #[root] fn renamed_box() { let _b = Box::new_in(1, Fixed); }
        "#,
    ));
    checked.root("crate::fake").assert(&[], false, &[]);
    checked.root("crate::fake_box").assert(&[], false, &[]);
    checked.root("crate::renamed").assert(&[], true, &[]);
    checked.root("crate::renamed_box").assert(&[], true, &[]);
}

#[test]
fn both_heaps_keep_the_names_of_their_operations() {
    let checked = analyze(&marked(
        r#"
        use std::alloc::System;
        #[root] fn global(v: &mut Vec<u32>) { v.push(1) }
        #[root] fn system(v: &mut Vec<u32, System>) { v.push(1) }
        #[root] fn system_box() { let _b = Box::new_in(1, System); }
        #[root] fn system_shrink(v: &mut Vec<u32, System>) { v.shrink_to_fit() }
        "#,
    ));
    for path in checked.paths() {
        checked.root(path).assert(&[], true, &[]);
    }
    for path in ["crate::global", "crate::system"] {
        let observation = &observations(checked.root(path).nodes[0])[0];
        assert_eq!(observation.operation, "alloc::vec::Vec::push");
        assert!(observation.site.is_some());
    }
}

#[test]
fn exhaustion_is_separate_from_heap_use() {
    let checked = analyze(&marked(&format!(
        r#"{FIXED}
        #[root] fn push(v: &mut Vec<u32, Bump<'_>>) {{ v.push(1) }}
        #[root] fn with_capacity(a: Bump<'_>) {{ let _v = Vec::<u32, _>::with_capacity_in(4, a); }}
        #[root] fn boxed(a: Bump<'_>) {{ let _b = Box::new_in(1, a); }}
        #[root] fn reserved_push(v: &mut Vec<u32, Bump<'_>>) {{ if v.try_reserve(1).is_ok() {{ v.push(1) }} }}
        #[root] fn heap_push(v: &mut Vec<u32>) {{ v.push(1) }}
        #[root] fn heap_box() -> Box<u32> {{ Box::new(1) }}
        #[root] fn heap_text(n: u32) -> String {{ format!("{{n}}") }}
        #[root] fn heap_shared() -> std::rc::Rc<u32> {{ std::rc::Rc::new(1) }}
        #[root] fn explicit(l: Layout) {{ std::alloc::handle_alloc_error(l) }}
        "#
    )));
    for path in checked.paths() {
        let root = checked.root(path);
        assert!(root.may_exhaust(), "{path}\n{}", root.dump());
        assert_eq!(
            root.may_allocate(),
            path.starts_with("crate::heap_"),
            "{path}"
        );
        assert_eq!(root.unknowns(), [], "{path}");
    }
    assert_eq!(checked.paths().len(), 9);

    let checked = analyze(&marked(&format!(
        r#"{FIXED}
        fn try_push<T>(v: &mut Vec<T, Bump<'_>>, value: T) -> Result<(), T> {{
            if v.try_reserve(1).is_err() {{ return Err(value); }}
            let length = v.len();
            match v.spare_capacity_mut() {{ [slot, ..] => {{ slot.write(value); }} [] => return Err(value) }}
            unsafe {{ v.set_len(length + 1) }};
            Ok(())
        }}
        #[root] fn fallible_push(v: &mut Vec<u32, Bump<'_>>) -> Result<(), u32> {{ try_push(v, 1) }}
        #[root] fn try_reserve(v: &mut Vec<u32, Bump<'_>>) -> bool {{ v.try_reserve(1).is_ok() }}
        #[root] fn settled(mut v: Vec<u32, Bump<'_>>) {{ v.pop(); v.truncate(1); v.clear(); }}
        #[root] fn overflow(a: u32, b: u32) -> u32 {{ a.checked_add(b).unwrap() }}
        #[root] fn heap_request(l: Layout) -> bool {{ Global.allocate(l).is_ok() }}
        #[root] fn heap_reserve(v: &mut Vec<u32>) -> bool {{ v.try_reserve(1).is_ok() }}
        "#
    )));
    for path in checked.paths() {
        let root = checked.root(path);
        assert!(!root.may_exhaust(), "{path}\n{}", root.dump());
        assert_eq!(
            root.may_allocate(),
            path.starts_with("crate::heap_"),
            "{path}"
        );
        assert_eq!(root.unknowns(), [], "{path}");
    }
    assert_eq!(checked.paths().len(), 6);
}

#[test]
fn a_rule_with_an_allocator_only_states_heap_storage() {
    let source = Source {
        name: "sample",
        package: "sample",
        text: "",
        dependencies: &[],
        is_inlined: false,
    };
    let rules = Workspace::new().compile(&source, rules::allocator_rules);

    assert_eq!(
        rules,
        [
            "alloc::raw_vec::RawVec::grow_one",
            "alloc::raw_vec::RawVecInner::finish_grow",
            "alloc::raw_vec::RawVecInner::grow_amortized",
            "alloc::raw_vec::RawVecInner::grow_exact",
            "alloc::raw_vec::RawVecInner::grow_one",
            "alloc::raw_vec::RawVecInner::try_allocate_in",
            "alloc::slice::[]::to_vec_in",
            "alloc::vec::Vec::extend_from_slice",
            "alloc::vec::Vec::push",
            "alloc::vec::Vec::reserve",
            "alloc::vec::Vec::reserve_exact",
            "alloc::vec::Vec::resize",
        ]
    );
}

#[test]
fn no_panic_of_alloc_hides_the_error_handler() {
    let source = Source {
        name: "sample",
        package: "sample",
        text: "",
        dependencies: &[],
        is_inlined: false,
    };
    let panics = Workspace::new().compile(&source, rules::panics_of_alloc);

    // none of these is reached from a failed request, the first two belong to the handler itself
    assert_eq!(
        panics,
        [
            "alloc::alloc::__alloc_error_handler::__rdl_alloc_error_handler",
            "alloc::alloc::handle_alloc_error::ct_error",
            "alloc::raw_vec::capacity_overflow",
            "alloc::rcs::arc::panic_arc_overflow",
            "alloc::vec::Vec::insert_mut::assert_failed",
            "alloc::vec::Vec::remove::assert_failed",
            "alloc::vec::Vec::split_off::assert_failed",
            "alloc::vec::Vec::swap_remove::assert_failed",
        ]
    );
}

#[test]
fn constant_function_pointers_are_resolved() {
    let checked = analyze(&marked(
        r#"
        use std::time::Instant;
        fn plain(a: u32) -> u32 { a + 1 }
        fn timed(a: u32) -> u32 { Instant::now(); a }
        const fn select<T>() -> fn(u32) -> u32 { if size_of::<T>() > 4 { timed } else { plain } }
        fn call<T>(a: u32) -> u32 { (const { select::<T>() })(a) }
        fn copied<T>(a: u32) -> u32 { let f = const { select::<T>() }; let g = f; g(a) }
        const TABLE: [fn(u32) -> u32; 2] = [plain, timed];
        #[root] fn small(a: u32) -> u32 { call::<u32>(a) + copied::<u32>(a) }
        #[root] fn large(a: u32) -> u32 { call::<u64>(a) }
        #[root] fn large_copied(a: u32) -> u32 { copied::<u64>(a) }
        #[root] fn changed(a: u32) -> u32 { let mut f = const { select::<u32>() }; if a > 1 { f = timed } f(a) }
        #[root] fn borrowed(a: u32, g: fn(&mut fn(u32) -> u32)) -> u32 { let mut f = const { select::<u32>() }; g(&mut f); f(a) }
        #[root] fn table(a: u32) -> u32 { TABLE[a as usize](a) }
        #[root] fn parameter(f: fn(u32) -> u32) -> u32 { f(1) }
        #[root] fn sort(v: &mut [u32]) { v.sort_unstable() }
        #[root] fn sort_timed(v: &mut [u32]) { v.sort_unstable_by(|a, b| { Instant::now(); a.cmp(b) }) }
        "#,
    ));
    for path in ["crate::small", "crate::sort"] {
        checked.root(path).assert(&[], false, &[]);
    }
    for path in ["crate::large", "crate::large_copied", "crate::sort_timed"] {
        checked.root(path).assert(&[Service::Clock], false, &[]);
    }
    for path in [
        "crate::changed",
        "crate::borrowed",
        "crate::table",
        "crate::parameter",
    ] {
        let unknowns = checked.root(path).unknowns();
        assert_eq!(unknowns, [UnknownReason::FunctionPointer], "{path}");
    }
    assert_eq!(checked.paths().len(), 9);
}

#[test]
fn constant_calls_follow_only_the_selected_unchanged_field() {
    let checked = analyze(&marked(
        r#"
        fn plain() {}
        fn timed() { std::time::Instant::now(); }
        struct Callbacks { tag: u8, first: fn(), second: fn() }
        const BOTH: Callbacks = Callbacks { tag: 1, first: plain, second: timed };
        const PAIR: (fn(), fn()) = (timed, plain);
        #[root] fn clean() { (BOTH.first)(); (PAIR.1)(); }
        #[root] fn timed_field() { (BOTH.second)(); }
        #[root] fn timed_tuple() { let f = PAIR.0; f(); }
        #[root] fn replaced(change: bool) {
            let mut v = BOTH;
            if change { v.first = timed; }
            (v.first)();
        }
        #[root] fn borrowed() {
            let mut v = BOTH;
            std::mem::swap(&mut v.first, &mut v.second);
            (v.first)();
        }
        "#,
    ));
    checked.root("crate::clean").assert(&[], false, &[]);
    for path in ["crate::timed_field", "crate::timed_tuple"] {
        checked.root(path).assert(&[Service::Clock], false, &[]);
    }
    for path in ["crate::replaced", "crate::borrowed"] {
        checked
            .root(path)
            .assert(&[], false, &[UnknownReason::FunctionPointer]);
    }
}

#[test]
fn generic_supertraits_and_nested_projections_are_caller_choices() {
    let checked = analyze(&marked(
        r#"
        trait Clock { fn tick(&self); }
        trait Source: Clock {}
        fn helper<T: Clock>(x: &T) { x.tick(); }
        #[root] fn written<T: Clock>(x: &T) { helper(x); }
        #[root] fn implied<T: Source>(x: &T) { helper(x); }
        #[root] fn repeated<T: Source + Clock>(x: &T) { helper(x); }
        #[root] fn option<F: Fn(u8) -> u8>(x: Option<u8>, f: F) -> Option<u8> { x.map(f) }
        #[root] fn position<T: Ord>(items: &[T], key: &T) -> Option<usize> { items.iter().position(|x| x == key) }
        trait A { type B: C; fn b(&self) -> Self::B; }
        trait C { type D: Clone; fn d(&self) -> Self::D; }
        #[root] fn nested<T: A>(t: &T) { let _ = t.b().d().clone(); }
        "#,
    ));
    for path in [
        "crate::written<T>",
        "crate::repeated<T>",
        "crate::implied<T>",
        "crate::option<F>",
        "crate::position<T>",
        "crate::nested<T>",
    ] {
        checked.root(path).assert(&[], false, &[]);
    }
    let reports = checked.graph_reports();
    let nested = reports
        .iter()
        .find(|report| report.path().as_str() == "crate::nested<T>")
        .unwrap();
    let CheckScope::Generic { through_caller } = nested.scope() else {
        panic!()
    };
    assert!(through_caller.contains(&CallerOperation::Drop("<<T as A>::B as C>::D".to_owned())));
}

#[test]
fn generic_specialization_cannot_hide_a_clock() {
    let checked = analyze(&marked(
        r#"
        #![feature(specialization)]
        trait Hidden { fn hit(&self); }
        impl<T> Hidden for T { default fn hit(&self) {} }
        impl Hidden for u8 { fn hit(&self) { std::time::Instant::now(); } }
        #[root] fn dispatch<T>(value: &T) { value.hit(); }
        #[root] fn exposed() { dispatch(&1u8); }
        #[root] fn ordinary() { dispatch(&1u16); }
        "#,
    ));
    checked
        .root("crate::dispatch<T>")
        .assert(&[], false, &[UnknownReason::UnresolvedGeneric]);
    checked
        .root("crate::exposed")
        .assert(&[Service::Clock], false, &[]);
    checked.root("crate::ordinary").assert(&[], false, &[]);
}

#[test]
fn generic_drop_follows_wrappers_but_stops_at_the_parameter() {
    let checked = analyze(&marked(
        r#"
        struct Wrapper<T>(T);
        impl<T> Drop for Wrapper<T> { fn drop(&mut self) { std::time::Instant::now(); } }
        #[root] fn discard<T>(item: T) { drop(Wrapper(Some(item))); }
        #[root] fn many<T, const N: usize>(items: [T; N]) { drop(items); }
        #[root] fn trivial<T: Copy>(_: T) {}
        "#,
    ));
    checked
        .root("crate::discard<T>")
        .assert(&[Service::Clock], false, &[]);
    checked
        .root("crate::many<T, const N>")
        .assert(&[], false, &[]);
    let reports = checked.graph_reports();
    for root in reports {
        let expected = if root.path().as_str() == "crate::trivial<T>" {
            BTreeSet::new()
        } else {
            BTreeSet::from([CallerOperation::Drop("T".to_owned())])
        };
        assert_eq!(
            root.scope(),
            &CheckScope::Generic {
                through_caller: expected
            },
            "{}",
            root.path()
        );
    }
}

#[test]
fn generic_bounds_match_the_entire_trait_reference() {
    let checked = analyze(&marked(
        r#"
        trait Read<A> { fn read(&self, key: A); }
        trait Hidden: Read<bool> {}
        #[root] fn key<T: Hidden + Read<u8>>(item: &T) { item.read(true); }
        #[root] fn receiver<T: Read<bool>, U: Hidden>(_: &T, item: &U) { item.read(true); }
        #[root] fn borrowed<T: for<'a> Read<&'a u8>>(item: &T) { item.read(&1); }
        "#,
    ));
    for path in [
        "crate::key<T>",
        "crate::receiver<T, U>",
        "crate::borrowed<T>",
    ] {
        checked.root(path).assert(&[], false, &[]);
    }
}

#[test]
fn private_sort_follows_nested_choices_and_both_partition_functions() {
    let checked = analyze(&marked(
        r#"
        #[root] fn order<T: Ord>(items: &mut [T]) { items.sort_unstable(); }
        #[root] fn key<T: Ord>(items: &mut [T]) {
            items.sort_unstable_by(|x,y| {std::time::Instant::now(); x.cmp(y)});
        }
        #[root] fn collect<'a,T: Clone>(items: &'a [T], output: &mut Vec<T>) {
            output.extend_from_slice(items);
        }
    "#,
    ));
    let order = checked.root("crate::order<T>");
    order.assert(&[], false, &[]);
    checked
        .root("crate::key<T>")
        .assert(&[Service::Clock], false, &[]);
    for label in [
        "partition_hoare_branchy_cyclic",
        "partition_lomuto_branchless_cyclic",
        "UnstableSmallSortFreezeTypeImpl",
        "small_sort_network",
        "small_sort_general",
    ] {
        assert!(
            order.nodes.iter().any(|node| node.label.contains(label)),
            "missing {label}\n{}",
            order.dump()
        );
    }
    // the reference lifetime is erased. Both the default Clone loop and
    // the TrivialClone slice implementation can run for some T
    let collect = checked.root("crate::collect<T>");
    collect.assert(&[], true, &[]);
    for label in ["append_elements", "Cloned<"] {
        assert!(
            collect.nodes.iter().any(|node| node.label.contains(label)),
            "missing {label}\n{}",
            collect.dump()
        );
    }
}

pub(super) fn inspect_specialization(text: &str, inspect: impl FnOnce(TyCtxt<'_>) + Send) {
    Workspace::new().compile(
        &Source {
            name: "sample",
            package: "sample",
            text: &marked(text),
            dependencies: &[],
            is_inlined: false,
        },
        inspect,
    )
}

#[test]
fn generic_associated_types_use_their_declared_bounds() {
    let checked = analyze(&marked(
        r#"
        trait Clock { fn tick(&self); }
        trait Has { type Source: Clock; }
        trait Unbounded { type Source; }
        #[root] fn named<P: Unbounded>(x: &P::Source) where P::Source: Clock { x.tick(); }
        #[root] fn implicit<P: Has>(x: &P::Source) { x.tick(); }
        #[root] fn explicit<P: Has>(x: &P::Source) where P::Source: Clock { x.tick(); }
        "#,
    ));
    checked.root("crate::implicit<P>").assert(&[], false, &[]);
    checked.root("crate::named<P>").assert(&[], false, &[]);
    checked.root("crate::explicit<P>").assert(&[], false, &[]);
}

#[test]
fn generic_projection_owner_must_come_from_the_root() {
    let checked = analyze(&marked(
        r#"
        trait Clock { type Instant: Copy + std::ops::Sub<Output = u64>; fn now(&self) -> Self::Instant; }
        trait Timer: Clock {}
        trait Sink { fn send(&mut self); }
        trait Senders { fn writer(&self) -> impl Sink; }
        #[root] fn duration<C: Clock>(clock: &C, start: C::Instant) -> u64 { clock.now() - start }
        #[root] fn difference<C: Timer>(a: C::Instant, b: C::Instant) -> u64 { a - b }
        #[root] fn write<S: Senders>(s: &S) { s.writer().send(); }
        struct Host;
        impl Sink for Host { fn send(&mut self) { std::time::Instant::now(); } }
        impl Senders for Host { fn writer(&self) -> impl Sink { Host } }
        #[root] fn exposed() { write(&Host); }
        "#,
    ));
    for path in [
        "crate::duration<C>",
        "crate::difference<C>",
        "crate::write<S>",
    ] {
        checked.root(path).assert(&[], false, &[]);
    }
    checked
        .root("crate::exposed")
        .assert(&[Service::Clock], false, &[]);
}

#[test]
fn generic_unnamed_projection_cannot_supply_a_service() {
    let checked = analyze(&marked(
        r#"
        #![feature(specialization)]
        trait Clock { fn tick(&self); }
        struct Host;
        impl Clock for Host { fn tick(&self) { std::time::Instant::now(); } }
        trait Hidden { type Source: Clock; }
        impl<T> Hidden for T { default type Source = Host; }
        impl Hidden for u8 { type Source = Host; }
        #[root] fn dispatch<T>(value: &<T as Hidden>::Source) { value.tick(); }
        #[root] fn repeated<T>(value: &<T as Hidden>::Source)
            where <T as Hidden>::Source: Clock { value.tick(); }
        #[root] fn exposed() { dispatch::<u8>(&Host); }
        "#,
    ));
    checked
        .root("crate::dispatch<T>")
        .assert(&[], false, &[UnknownReason::UnresolvedGeneric]);
    checked
        .root("crate::repeated<T>")
        .assert(&[], false, &[UnknownReason::UnresolvedGeneric]);
    checked
        .root("crate::exposed")
        .assert(&[Service::Clock], false, &[]);
}

#[test]
fn generic_known_associated_type_is_checked_inside_the_root() {
    let checked = analyze(&marked(
        r#"
        trait Clock { fn tick(&self); }
        struct Host;
        impl Clock for Host { fn tick(&self) { std::time::Instant::now(); } }
        trait Provider { type Source: Clock; fn clock(&self) -> Self::Source; }
        #[root] fn read<P: Provider<Source = Host>>(p: &P) { p.clock().tick(); }
        #[root] fn compare(a: &impl Clock, b: &impl Clock) { a.tick(); b.tick(); }
        "#,
    ));
    checked
        .root("crate::read<P>")
        .assert(&[Service::Clock], false, &[]);
    let reports = checked.graph_reports();
    let compare = reports
        .iter()
        .find(|report| report.path().as_str() == "crate::compare<impl#0, impl#1>")
        .unwrap();
    assert_eq!(
        compare.scope(),
        &CheckScope::Generic {
            through_caller: BTreeSet::from([
                CallerOperation::Call("<impl#0 as Clock>::tick".to_owned()),
                CallerOperation::Call("<impl#1 as Clock>::tick".to_owned()),
            ])
        }
    );
}

#[test]
fn generic_bound_on_a_different_key_or_receiver_cannot_cover_dispatch() {
    let checked = analyze(&marked(
        r#"
        #![feature(specialization)]
        trait Read<A> { fn read(&self, key: A); }
        impl<T> Read<bool> for T { default fn read(&self, _: bool) {} }
        impl Read<bool> for u8 { fn read(&self, _: bool) { std::time::Instant::now(); } }
        fn helper<T: Read<bool>>(item: &T) { item.read(true); }
        #[root] fn wrong_key<T: Read<u8>>(item: &T) { helper(item); }
        #[root] fn wrong_receiver<T, U: Read<bool>>(_: &U, item: &T) { helper(item); }
        #[root] fn named<T: Read<bool>>(item: &T) { helper(item); }
    "#,
    ));
    for path in ["crate::wrong_key<T>", "crate::wrong_receiver<T, U>"] {
        checked
            .root(path)
            .assert(&[], false, &[UnknownReason::UnresolvedGeneric]);
    }
    checked.root("crate::named<T>").assert(&[], false, &[]);
}

#[test]
fn tracked_coercions_keep_callback_work_and_result_drops() {
    let checked = analyze(&marked(
        r#"
        struct Token;
        impl Drop for Token { fn drop(&mut self) { std::time::Instant::now(); } }
        #[track_caller]
        fn work(input: &[u8]) -> Token {
            let lock = std::sync::Mutex::new(input.to_vec());
            drop(lock.lock().unwrap());
            Token
        }
        trait Job { fn run(&self, input: &[u8]) -> Token; }
        impl Job for () {
            #[track_caller] fn run(&self, input: &[u8]) -> Token { work(input) }
        }
        #[root] fn pointer<T>(_: &T) -> fn(&[u8]) -> Token { work }
        #[root] fn object<T>(_: &T) -> &'static dyn Job { &() }
    "#,
    ));
    let reports = checked.graph_reports();
    for path in ["crate::pointer<T>", "crate::object<T>"] {
        let root = checked.root(path);
        root.assert(&[Service::Clock], true, &[]);
        assert!(root.observed().any(|o| o.fact == Fact::MayCopy), "{path}");
        let report = reports.iter().find(|r| r.path().as_str() == path).unwrap();
        assert!(report.inferred().may_wait, "{path}");
    }
}

#[test]
fn handed_callbacks_and_drops_are_still_the_functions_work() {
    let checked = analyze(&marked(
        r#"
        fn host() { std::time::Instant::now(); }
        fn pure() {}
        struct Timer;
        impl Drop for Timer { fn drop(&mut self) { host(); } }
        struct Wrap<T>(T);
        struct Pointer(fn());
        const HOST: fn() = host;
        const PURE: fn() = pure;
        struct Object<'a>(&'a dyn Fn());
        trait Runner {
            fn run<F: FnOnce()>(&self, f: F);
            fn produce<T, F: FnOnce() -> T>(&self, f: F);
            fn pointer(&self, f: fn());
            fn object(&self, f: &dyn Fn());
            fn take<T>(&self, value: T);
            fn format(&self, f: &mut std::fmt::Formatter<'_>);
        }
        #[root] fn required<R: Runner>(r: &R) { r.run(host); }
        #[root] fn direct<R: Runner>(r: &R) { r.pointer(host); }
        #[root] fn object<R: Runner>(r: &R) { r.object(&host); }
        #[root] fn moved<R: Runner>(r: &R) { r.take(Timer); }
        #[root] fn result<R: Runner>(r: &R) { r.produce(|| Timer); }
        #[root] fn wrapped<R: Runner>(r: &R) { r.take(Wrap(Timer)); }
        #[root] fn pointer_field<R: Runner>(r: &R) { r.take(Pointer(host)); }
        #[root] fn constant<R: Runner>(r: &R) { r.pointer(HOST); }
        #[root] fn constant_field<R: Runner>(r: &R) { r.take(Pointer(HOST)); }
        #[root] fn object_field<R: Runner>(r: &R) { r.take(Object(&host)); }
        #[root] fn closure_pointer<R: Runner>(r: &R) { r.pointer(|| host()); }
        fn callback() -> fn() { host }
        #[root] fn from_helper<R: Runner>(r: &R) { r.pointer(callback()); }
        #[root] fn clean<R: Runner>(r: &R, fmt: &mut std::fmt::Formatter<'_>) {
            r.run(pure); r.pointer(pure); r.object(&pure); r.take(Wrap(()));
            r.pointer(PURE); r.take(Pointer(PURE));
            r.produce(|| 1u8);
            r.take(Pointer(pure)); r.take(Object(&pure)); r.pointer(|| {}); r.format(fmt);
        }
        #[root] fn for_each<I: Iterator<Item=u8>>(i: I) { i.for_each(|_| host()); }
        #[root] fn sum<I: Iterator<Item=u8>>(i: I) -> u32 {
            let mut n = 0;
            i.for_each(|b| n += u32::from(b));
            n
        }
        #[root] fn collect<I: Iterator<Item=u8>>(i: I) -> Vec<u8> { i.collect() }
        struct Ignore;
        impl FromIterator<u8> for Ignore {
            fn from_iter<T: IntoIterator<Item=u8>>(_: T) -> Self { Ignore }
        }
        #[root] fn ignore<I: Iterator<Item=u8>>(i: I) -> Ignore { i.collect() }
    "#,
    ));
    for name in [
        "required",
        "direct",
        "object",
        "moved",
        "result",
        "wrapped",
        "pointer_field",
        "constant",
        "constant_field",
        "object_field",
        "closure_pointer",
        "from_helper",
    ] {
        checked
            .root(&format!("crate::{name}<R>"))
            .assert(&[Service::Clock], false, &[]);
    }
    checked
        .root("crate::for_each<I>")
        .assert(&[Service::Clock], false, &[]);
    checked.root("crate::sum<I>").assert(&[], false, &[]);
    checked.root("crate::ignore<I>").assert(&[], false, &[]);
    checked.root("crate::clean<R>").assert(&[], false, &[]);
    let collect = checked.root("crate::collect<I>");
    assert!(
        collect.unknowns().contains(&UnknownReason::HandedOver),
        "{}",
        collect.dump()
    );
}

#[test]
fn handed_implementations_include_trait_arguments_and_generic_methods() {
    let checked = analyze(&marked(
        r#"
        struct Host;
        struct Fixed;
        trait Tick { fn tick(&self); }
        trait Clock: Tick {}
        impl Clock for Host {}
        impl Clock for Fixed {}
        impl Tick for Host { fn tick(&self) { std::time::Instant::now(); } }
        impl Tick for Fixed { fn tick(&self) {} }
        trait Timer { fn read<U>(&self, tag: &U); }
        impl Timer for Host { fn read<U>(&self, _: &U) { std::time::Instant::now(); } }
        impl Timer for Fixed { fn read<U>(&self, _: &U) {} }
        trait Run<T: Clock = Host> { fn call(&self, x: T); }
        trait Local<T: Clock = Fixed> { fn local(&self, x: T); }
        trait Associated {
            type Task: Clock;
            fn send(&self, x: Self::Task);
        }
        trait Sink {
            fn push<T: Clock>(&self, x: T);
            fn timer<T: Timer>(&self, x: &T);
        }
        #[root] fn default<R: Run>(r: &R) { r.call(Host); }
        #[root] fn arg<R: Run<Host>>(r: &R) { r.call(Host); }
        #[root] fn supplied<R: Sink>(r: &R) { r.push(Host); }
        #[root] fn generic<R: Sink>(r: &R) { r.timer(&Host); }
        #[root] fn associated<R: Associated<Task=Host>>(r: &R) { r.send(Host); }
        #[root] fn clean<R: Run<Fixed> + Local + Sink + Associated<Task=Fixed>>(r: &R) {
            r.call(Fixed); r.local(Fixed); r.push(Fixed); r.timer(&Fixed); r.send(Fixed);
        }
    "#,
    ));
    for name in ["default", "arg", "supplied", "generic", "associated"] {
        checked
            .root(&format!("crate::{name}<R>"))
            .assert(&[Service::Clock], false, &[]);
    }
    checked.root("crate::clean<R>").assert(&[], false, &[]);
}

#[test]
fn handed_storage_follows_allocations_and_detects_mutable_slots() {
    let checked = analyze(&marked(
        r#"
        fn host() { std::time::Instant::now(); }
        fn pure() {}
        struct Node { f: fn(), next: &'static Node }
        static FIRST: Node = Node { f: pure, next: &SECOND };
        static SECOND: Node = Node { f: host, next: &FIRST };
        static CLEAN: Node = Node { f: pure, next: &CLEAN };
        static MUTABLE: std::sync::Mutex<fn()> = std::sync::Mutex::new(pure);
        static INITIAL: std::sync::Mutex<fn()> = std::sync::Mutex::new(host);
        static DATA: std::sync::Mutex<u32> = std::sync::Mutex::new(5);
        struct Job;
        impl Drop for Job { fn drop(&mut self) { host(); } }
        static JOB: Job = Job;
        static TABLE: &dyn Sync = &JOB;
        static PLAIN: &dyn Sync = &1u8;
        fn helper() -> &'static dyn Sync { TABLE }
        trait Input { const OPS: Option<[fn(); 2]>; const ID: Option<usize>; }
        trait Sink { fn take<T>(&self, t: T); }
        #[root] fn cyclic<R: Sink>(r: &R) { r.take(&FIRST); }
        #[root] fn mutable<R: Sink>(r: &R) { r.take(&MUTABLE); }
        #[root] fn initial<R: Sink>(r: &R) { r.take(&INITIAL); }
        #[root] fn vtable<R: Sink>(r: &R) { r.take(helper()); }
        #[root] fn opaque<R: Sink + Input>(r: &R) { r.take(R::OPS); }
        #[root] fn clean<R: Sink + Input>(r: &R) {
            r.take(&CLEAN); r.take(&DATA); r.take(R::ID); r.take(PLAIN);
        }
    "#,
    ));
    checked
        .root("crate::cyclic<R>")
        .assert(&[Service::Clock], false, &[]);
    checked
        .root("crate::mutable<R>")
        .assert(&[], false, &[UnknownReason::HandedOver]);
    checked.root("crate::initial<R>").assert(
        &[Service::Clock],
        false,
        &[UnknownReason::HandedOver],
    );
    checked
        .root("crate::vtable<R>")
        .assert(&[Service::Clock], false, &[]);
    checked
        .root("crate::opaque<R>")
        .assert(&[], false, &[UnknownReason::HandedOver]);
    checked.root("crate::clean<R>").assert(&[], false, &[]);
}

#[test]
fn handed_interfaces_follow_gats_supertraits_and_cycles() {
    let checked = analyze(&marked(
        r#"
        fn host() { std::time::Instant::now(); }
        trait First { type Next: Second; }
        trait Start: First {}
        trait Second { type Last<T, const N: usize>: Last; }
        trait Last { fn run(); }
        struct Middle<T>(T);
        impl<T: Last> Second for Middle<T> { type Last<U, const N: usize> = T; }
        struct Task<T>(T);
        impl<T: Last> First for Task<T> { type Next = Middle<T>; }
        impl<T: Last> Start for Task<T> {}
        struct Bad;
        struct Good;
        impl Last for Bad { fn run() { host(); } }
        impl Last for Good { fn run() {} }
        trait Repeat { type Next: Repeat; }
        impl Repeat for Good { type Next = Good; }
        struct Grow<T>(T);
        impl<T> Repeat for Grow<T> { type Next = Grow<Grow<T>>; }
        trait Run {
            fn start<T: Start>(&self, task: T);
            fn repeat<T: Repeat>(&self, task: T);
        }
        #[root] fn deep<R: Run>(r: &R) { r.start(Task(Bad)); }
        #[root] fn clean<R: Run>(r: &R) { r.start(Task(Good)); r.repeat(Good); }
        #[root] fn growing<R: Run>(r: &R) { r.repeat(Grow(())); }
    "#,
    ));
    checked
        .root("crate::deep<R>")
        .assert(&[Service::Clock], false, &[]);
    checked.root("crate::clean<R>").assert(&[], false, &[]);
    checked
        .root("crate::growing<R>")
        .assert(&[], false, &[UnknownReason::HandedOver]);
}

#[test]
fn handed_custom_iterators_can_run_code_outside_next() {
    let checked = analyze(&marked(
        r#"
        struct Items;
        impl Iterator for Items {
            type Item = u8;
            fn next(&mut self) -> Option<u8> { None }
            fn size_hint(&self) -> (usize, Option<usize>) {
                std::time::Instant::now();
                (0, None)
            }
        }
        #[root] fn extend<E: Extend<u8>>(out: &mut E) { out.extend(Items); }
    "#,
    ));
    let root = checked.root("crate::extend<E>");
    assert!(root.services().contains(&Service::Clock), "{}", root.dump());
}

#[test]
fn handed_generic_callbacks_keep_const_parameter_types() {
    let checked = analyze(&marked(
        r#"
        trait Run { fn send<T: Job>(&self, t: T); }
        trait Job { fn execute<const N: usize>(&self); }
        struct Bad;
        struct Good;
        trait Act { fn act(); }
        impl<const N: usize> Act for [u8; N] { fn act() { std::time::Instant::now(); } }
        impl<const N: usize> Act for [u16; N] { fn act() {} }
        impl Job for Bad { fn execute<const N: usize>(&self) { <[u8; N]>::act(); } }
        impl Job for Good { fn execute<const N: usize>(&self) { <[u16; N]>::act(); } }
        #[root] fn bad<R: Run>(r: &R) { r.send(Bad); }
        #[root] fn clean<R: Run>(r: &R) { r.send(Good); }
    "#,
    ));
    checked
        .root("crate::bad<R>")
        .assert(&[Service::Clock], false, &[]);
    checked.root("crate::clean<R>").assert(&[], false, &[]);
}

#[test]
fn handed_trait_objects_and_returned_implementations() {
    let checked = analyze(&marked(
        r#"
        fn host() { std::time::Instant::now(); }
        struct Bad;
        struct Good;
        impl std::fmt::Display for Bad {
            fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { host(); Ok(()) }
        }
        impl std::fmt::Display for Good {
            fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { Ok(()) }
        }
        trait Run {
            fn make<F: Fn() -> D, D: std::fmt::Display>(&self, f: F);
            fn show(&self, x: &dyn std::fmt::Display);
            fn hrtb<F: for<'a> Fn(&'a u8) -> &'a dyn Fn()>(&self, f: F);
            fn store(&self, f: impl Fn() + 'static);
        }
        #[root] fn made<R: Run>(r: &R) { r.make(|| Bad); }
        #[root] fn shown<R: Run>(r: &R) { r.show(&Bad); }
        #[root] fn returned<R: Run>(r: &R) { r.hrtb(|_| &host); }
        #[root] fn stored<R: Run>(r: &R) { r.store(host); }
        #[root] fn clean<R: Run>(r: &R) {
            r.make(|| Good);
            r.show(&Good);
            r.hrtb(|_| &|| ());
            r.store(|| ());
        }
    "#,
    ));
    for name in ["made", "shown", "returned", "stored"] {
        checked
            .root(&format!("crate::{name}<R>"))
            .assert(&[Service::Clock], false, &[]);
    }
    checked.root("crate::clean<R>").assert(&[], false, &[]);
}

#[path = "quantities_tests.rs"]
mod quantities;

#[path = "tests/public_api.rs"]
mod public_api;

#[test]
fn initializers_and_unwind_callbacks_include_first_use_and_drops() {
    let checked = analyze(&marked(
        r#"
    use std::{sync::{Once,OnceLock,LazyLock},time::Instant,cell::Cell};
    thread_local! {
        static X: Instant=Instant::now();
        static Y: Cell<usize>=const{Cell::new(1)};
        static Z:String=String::new();
        static PLAIN: usize=1;
        static OTHER: usize={Instant::now(); 1};
        static SET: Cell<usize>=Cell::new({Instant::now(); 1});
        static OWNING: Cell<String>=Cell::new({Instant::now();String::new()});
        static OWNED:String=const{String::new()};
    }
    static LX: LazyLock<Instant>=LazyLock::new(Instant::now);
    static NUM: LazyLock<usize>=LazyLock::new(||1);
    static TIMED: LazyLock<usize>=LazyLock::new(||{Instant::now();1});
    struct Tick;
    impl Drop for Tick { fn drop(&mut self){Instant::now();} }
    #[root] fn once(){static O:Once=Once::new(); O.call_once(||{Instant::now();});}
    #[root] fn forced(){static O:Once=Once::new(); O.call_once_force(|_|{Instant::now();});}
    #[root] fn unused(){static O:Once=Once::new(); let t=Tick; O.call_once(move||std::mem::forget(t));}
    #[root] fn lock()->Instant{static O:OnceLock<Instant>=OnceLock::new(); *O.get_or_init(Instant::now)}
    #[root] fn quiet()->u8{static O:OnceLock<u8>=OnceLock::new(); *O.get_or_init(||1)}
    #[root] fn alloc()->usize{static O:OnceLock<Box<u8>>=OnceLock::new(); **O.get_or_init(||Box::new(1)) as usize}
    #[root] fn lazy()->Instant{*LX}
    #[root] fn local_lazy()->usize{*LazyLock::new(||{Instant::now();1})}
    #[root] fn static_plain()->usize{*NUM}
    #[root] fn static_timed()->usize{*LazyLock::force(&TIMED)}
    #[root] fn parameter(x:&LazyLock<usize>)->usize{**x}
    #[root] fn tls()->Instant{X.with(|x|*x)}
    #[root] fn plain()->usize{Y.get()}
    #[root] fn dtor()->usize{Z.with(String::len)}
    #[root] fn const_dtor()->usize{OWNED.with(String::len)}
    #[root] fn same_plain()->usize{PLAIN.with(|x|*x)}
    #[root] fn same_timed()->usize{OTHER.with(|x|*x)}
    #[root] fn set(){SET.set(4)}
    #[root] fn set_owned(){OWNING.set(String::new())}
    #[root] fn tls_callback()->Instant{Y.with(|_|Instant::now())}
    #[root] fn tls_pointer(f:fn(&usize))->(){PLAIN.with(f)}
    #[root] fn passed(k:&'static std::thread::LocalKey<usize>)->usize{k.with(|x|*x)}
    #[root] fn caught()->std::thread::Result<Instant>{std::panic::catch_unwind(Instant::now)}
    #[root] fn guarded()->std::thread::Result<u32>{std::panic::catch_unwind(||42)}
    #[root] fn guarded_alloc()->std::thread::Result<Box<u32>>{std::panic::catch_unwind(||Box::new(42))}
    #[root] fn discarded()->bool{std::panic::catch_unwind(||42).is_ok()}
    "#,
    ));

    for name in [
        "once",
        "forced",
        "unused",
        "lock",
        "lazy",
        "local_lazy",
        "static_timed",
        "tls",
        "same_timed",
        "tls_callback",
    ] {
        checked
            .root(&format!("crate::{name}"))
            .assert(&[Service::Clock], false, &[]);
    }
    for name in ["quiet", "static_plain", "same_plain", "plain", "set"] {
        checked
            .root(&format!("crate::{name}"))
            .assert(&[], false, &[]);
    }
    checked
        .root("crate::caught")
        .assert(&[Service::Clock], true, &[]);
    assert!(
        checked
            .root("crate::guarded_alloc")
            .rules()
            .contains("alloc::box-new")
    );
    for name in [
        "alloc",
        "guarded",
        "guarded_alloc",
        "dtor",
        "const_dtor",
        "set_owned",
    ] {
        checked
            .root(&format!("crate::{name}"))
            .assert(&[], true, &[]);
    }
    for name in ["parameter", "tls_pointer"] {
        checked.root(&format!("crate::{name}")).assert(
            &[],
            false,
            &[UnknownReason::FunctionPointer],
        );
    }
    checked
        .root("crate::passed")
        .assert(&[], false, &[UnknownReason::TlsInit]);
    checked
        .root("crate::discarded")
        .assert(&[], true, &[UnknownReason::DynamicDispatch]);
}

#[test]
fn arithmetic_has_no_service_but_cpu_state_is_unknown() {
    let checked = analyze(&marked(
        r#"
    use core::arch::{asm,x86_64::*};
    #[root] fn carry(a:u64,b:u64,r:&mut u64)->u8 { _addcarry_u64(0,a,b,r) }
    #[root] fn borrow(a:u64,b:u64,r:&mut u64)->u8 { _subborrow_u64(0,a,b,r) }
    #[root] fn lanes(a:__m128,b:__m128)->__m128 { unsafe { _mm_max_ps(a,b) } }
    #[root] fn packed(a:__m256i,b:__m256i)->__m256i { unsafe { _mm256_madd_epi16(a,b) } }
    #[root] fn cycles()->u64 { unsafe { _rdtsc() } }
    #[root] fn counted(aux:&mut u32)->u64 { unsafe { __rdtscp(aux) } }
    #[root] fn random(r:&mut u64)->i32 { unsafe { _rdrand64_step(r) } }
    #[root] fn seed(r:&mut u64)->i32 { unsafe { _rdseed64_step(r) } }
    #[root] fn pure(mut x:u64)->u64 { unsafe {asm!("inc {}", inout(reg) x, options(pure, nomem))}; x }
    #[root] fn reads(x:&u64)->u64 { let y; unsafe {asm!("mov {}, [{}]", out(reg) y, in(reg) x, options(pure, readonly))}; y }
    #[root] fn impure() { unsafe {asm!("nop",options(nomem))} }
    "#,
    ));
    for name in ["carry", "borrow", "lanes", "packed", "pure", "reads"] {
        checked
            .root(&format!("crate::{name}"))
            .assert(&[], false, &[]);
    }
    for name in ["cycles", "counted", "random", "seed"] {
        checked.root(&format!("crate::{name}")).assert(
            &[],
            false,
            &[UnknownReason::UnmodeledIntrinsic],
        );
    }
    checked
        .root("crate::impure")
        .assert(&[], false, &[UnknownReason::InlineAssembly]);
    assert!(checked.assumptions.contains(&Assumption::PureAssembly));
}

#[test]
fn zero_size_eliminates_storage_but_keeps_element_code() {
    let checked = analyze(&marked(
        r#"
    use std::time::Instant;
    #[repr(align(64))] struct Empty;
    impl Clone for Empty {fn clone(&self)->Self{Instant::now();Empty}}
    struct Dropped;
    impl Drop for Dropped { fn drop(&mut self){Instant::now();} }
    #[root] fn empty()->Box<Empty>{Box::new(Empty)}
    #[root] fn unit()->Box<()>{Box::new(())}
    #[root] fn bytes()->Box<u8>{Box::new(0)}
    #[root] fn push(v:&mut Vec<Empty>){v.push(Empty); v.reserve(1);}
    #[root] fn many()->Vec<()>{let mut v=Vec::with_capacity(5);v.resize(5,());v}
    #[root] fn slice(s:&[()])->Vec<()>{s.to_vec()}
    #[root] fn copied(s:&[Empty])->Vec<Empty>{s.to_vec()}
    #[root] fn dropped(){drop(Box::new(Dropped))}
    #[root] fn capacity()->Vec<u8>{Vec::with_capacity(0)}
    #[root] fn empty_slice()->Vec<u8>{[].to_vec()}
    "#,
    ));
    for name in ["empty", "unit", "push", "many", "slice"] {
        checked
            .root(&format!("crate::{name}"))
            .assert(&[], false, &[]);
    }
    for name in ["bytes", "capacity", "empty_slice"] {
        checked
            .root(&format!("crate::{name}"))
            .assert(&[], true, &[]);
    }
    for name in ["copied", "dropped"] {
        checked
            .root(&format!("crate::{name}"))
            .assert(&[Service::Clock], false, &[]);
    }
}

#[test]
fn service_rules_keep_path_code_and_separate_numbers_from_names() {
    let checked = analyze(&marked(
        r#"
    use std::{fs,io,net::{TcpStream, SocketAddr,ToSocketAddrs},os::unix::net::UnixStream,path::Path,time::{Instant,Duration}};
    struct Custom;
    impl AsRef<Path> for Custom {
        fn as_ref(&self)->&Path {Instant::now(); Path::new("socket")}
    }
    #[root] fn path()->io::Result<bool>{fs::exists(Custom)}
    #[root] fn socket()->io::Result<UnixStream>{UnixStream::connect(Custom)}
    use std::{borrow::Cow,os::unix::net::{UnixDatagram, UnixListener}};
    #[root] fn cow(p:Cow<'_,Path>)->io::Result<UnixStream>{UnixStream::connect(p)}
    #[root] fn boxed(p:Box<Path>)->io::Result<UnixStream>{UnixStream::connect(p)}
    #[root] fn datagram(s:&UnixDatagram,p:Cow<'_,Path>)->io::Result<usize>{s.send_to(b"x",p)}
    struct Owned;
    impl AsRef<Path> for Owned { fn as_ref(&self)->&Path {Path::new("socket")} }
    impl Drop for Owned {fn drop(&mut self){Instant::now();}}
    #[root] fn dropped_path()->io::Result<UnixListener>{UnixListener::bind(Owned)}
    #[root] fn timed(a:&SocketAddr)->io::Result<TcpStream>{TcpStream::connect_timeout(a,Duration::from_secs(1))}
    #[root] fn numeric(a:SocketAddr)->io::Result<TcpStream>{TcpStream::connect(a)}
    #[root] fn ip(a:SocketAddr)->io::Result<impl Iterator<Item=SocketAddr>>{a.to_socket_addrs()}
    #[root] fn host(s:&str)->io::Result<impl Iterator<Item=SocketAddr>>{(s,123).to_socket_addrs()}
    #[root] fn id()->u32{std::process::id()}
    #[root] fn sync(f:&fs::File)->io::Result<()>{f.sync_all()}
    #[root] fn accept(l:&std::net::TcpListener)->Option<io::Result<TcpStream>>{l.incoming().next()}
    #[root] fn relay(f:&mut fs::File,s:&mut TcpStream)->io::Result<u64>{io::copy(f,s)}
    impl io::Read for Custom {
        fn read(&mut self,_:&mut [u8])->io::Result<usize>{Instant::now(); Ok(0)}
    }
    #[root] fn custom_copy(s:&mut TcpStream)->io::Result<u64>{io::copy(&mut Custom,s)}
    "#,
    ));
    checked
        .root("crate::path")
        .assert(&[Service::Fs, Service::Clock], true, &[]);
    for name in ["socket", "timed", "dropped_path"] {
        checked
            .root(&format!("crate::{name}"))
            .assert(&[Service::Net, Service::Clock], false, &[]);
    }
    for name in ["cow", "boxed", "datagram"] {
        checked
            .root(&format!("crate::{name}"))
            .assert(&[Service::Net], false, &[]);
    }
    checked
        .root("crate::numeric")
        .assert(&[Service::Net], false, &[]);
    checked.root("crate::ip").assert(&[], false, &[]);
    checked
        .root("crate::host")
        .assert(&[Service::Net], true, &[]);
    checked
        .root("crate::id")
        .assert(&[Service::Process], false, &[]);
    checked
        .root("crate::sync")
        .assert(&[Service::Fs], false, &[]);
    checked
        .root("crate::accept")
        .assert(&[Service::Net], false, &[]);
    checked
        .root("crate::relay")
        .assert(&[Service::Fs, Service::Net], false, &[]);
    let custom = checked.root("crate::custom_copy");
    assert!(
        custom.services().contains(&Service::Clock),
        "{}",
        custom.dump()
    );
}

#[test]
fn assembly_outputs_invalidate_a_constant_function_pointer() {
    let checked = analyze(&marked(
        r#"
        use std::arch::asm;
        fn quiet() -> u64 { 1 }
        fn noisy() -> u64 { std::time::Instant::now(); *Box::new(2) }
        const QUIET: fn() -> u64 = quiet;
        #[root] fn overwrite(other: fn() -> u64) -> u64 {
            let mut chosen = QUIET;
            unsafe { asm!("mov {}, {}", inout(reg) chosen, in(reg) other, options(pure, nomem)) }
            chosen()
        }
        #[root] fn output(other: fn() -> u64) -> u64 {
            let mut chosen = QUIET;
            unsafe { asm!("mov {}, {}", out(reg) chosen, in(reg) other, options(pure, readonly)) }
            chosen()
        }
        #[root] fn select(which: u64) -> u64 {
            let mut chosen = QUIET;
            let other: fn() -> u64 = noisy;
            unsafe {
                asm!("test {0}, {0}", "cmovnz {1}, {2}",
                     in(reg) which, inout(reg) chosen, in(reg) other, options(pure, nomem))
            }
            chosen()
        }
        "#,
    ));
    let actual = ["overwrite", "output", "select"]
        .map(|name| checked.root(&format!("crate::{name}")).unknowns());
    assert_eq!(actual, [[UnknownReason::FunctionPointer]; 3]);
}

#[test]
fn home_lookup_can_read_the_user_database() {
    let checked = analyze(&marked(
        r#"
        #![feature(fs_home_dirs)]
        use std::{fs::HomeDirs, os::unix::fs::HomeDirsExt};
        #[root] fn home() -> Option<std::path::PathBuf> { std::env::home_dir() }
        #[root] fn xdg() -> std::io::Result<HomeDirs> { HomeDirs::xdg() }
        "#,
    ));
    let services = ["crate::home", "crate::xdg"].map(|path| checked.root(path).services());
    assert_eq!(services, [[Service::Fs, Service::Env]; 2]);
}

#[test]
fn foreign_lazy_static_leaves_the_other_contract_intact() {
    let checked = analyze(&marked(
        r#"
        unsafe extern "Rust" { static ELSEWHERE: std::sync::LazyLock<u32>; }
        #[root] fn foreign() -> u32 { unsafe { *ELSEWHERE } }
        #[root] fn local() -> u32 { 1 }
        "#,
    ));
    checked
        .root("crate::foreign")
        .assert(&[], false, &[UnknownReason::FunctionPointer]);
    checked.root("crate::local").assert(&[], false, &[]);
}

#[test]
fn borrowed_lazy_values_keep_their_own_initializers() {
    let checked = analyze(&marked(
        r#"
        use std::sync::LazyLock;
        static TEXT: LazyLock<&'static str> = LazyLock::new(|| "x");
        static TIMED: LazyLock<&'static str> = LazyLock::new(|| { std::time::Instant::now(); "y" });
        #[root] fn text() -> usize { TEXT.len() }
        #[root] fn timed() -> usize { TIMED.len() }
        "#,
    ));
    let actual = ["crate::text", "crate::timed"].map(|path| {
        let root = checked.root(path);
        (root.services(), root.unknowns())
    });
    assert_eq!(actual, [(vec![], vec![]), (vec![Service::Clock], vec![])]);
}

#[path = "tests/maps.rs"]
mod maps;

#[path = "tests/panic_helpers.rs"]
mod panic_helpers;

#[path = "tests/variation.rs"]
mod variation;

#[test]
fn generic_object_helpers_keep_the_receiver_and_the_root_bounds() {
    let checked = analyze(&marked(
        r#"
        trait Base { fn act(&self); }
        trait Task: Base {}
        struct Timed;
        impl Base for Timed { fn act(&self) { std::time::Instant::now(); } }
        impl Task for Timed {}
        fn call(x: &dyn Task) { x.act(); }
        fn forward<T: Task>(x: &T) { call(x); }
        #[root] fn generic<T: Task>(x: &T) { forward(x); }
        #[root] fn concrete() { generic(&Timed); }
        #[root] fn erased(x: &dyn Task) { call(x); }
        "#,
    ));
    checked.root("crate::generic<T>").assert(&[], false, &[]);
    checked
        .root("crate::concrete")
        .assert(&[Service::Clock], false, &[]);
    checked
        .root("crate::erased")
        .assert(&[], false, &[UnknownReason::DynamicDispatch]);
}

#[test]
fn generic_sized_receiver_selects_the_final_blanket_body() {
    let checked = analyze(&marked(
        r#"
        trait Read { fn read(&self); }
        impl<T: ?Sized> Read for T { fn read(&self) { std::time::Instant::now(); } }
        #[root] fn known<T>(value: &T) { value.read(); }
        #[root] fn maybe_object<T: ?Sized>(value: &T) { value.read(); }
    "#,
    ));
    checked
        .root("crate::known<T>")
        .assert(&[Service::Clock], false, &[]);
    checked
        .root("crate::maybe_object<T>")
        .assert(&[], false, &[UnknownReason::UnresolvedGeneric]);
}

#[test]
fn handed_storage_respects_shared_borrows_and_tracks_mutable_targets() {
    let checked = analyze(&marked(
        r#"
        use std::{cell::{RefCell, RefMut}, collections::VecDeque, fmt::Write, rc::Rc, sync::{Mutex, MutexGuard}};
        struct Late;
        impl Drop for Late { fn drop(&mut self) { std::time::Instant::now(); } }
        type Slot = Option<Late>;
        struct Guard<'a, T> { pub inner: &'a mut T }
        trait Sink {
            fn take<T>(&self, value: T);
            fn write(&self, writer: &mut dyn Write);
        }
        #[root] fn slot<S: Sink>(s: &S, x: &mut Slot) { s.take(x); }
        #[root] fn list<S: Sink>(s: &S, x: &mut Vec<Late>) { s.take(x); }
        #[root] fn queue<S: Sink>(s: &S, x: &mut VecDeque<Late>) { s.take(x); }
        #[root] fn boxed<S: Sink>(s: &S, x: &mut Box<Slot>) { s.take(x); }
        #[root] fn slice<S: Sink>(s: &S, x: &mut [Slot]) { s.take(x); }
        #[root] fn cell<S: Sink>(s: &S, x: &Rc<RefCell<Slot>>) { s.take(x); }
        #[root] fn mutex<S: Sink>(s: &S, x: &Mutex<Slot>) { s.take(x); }
        #[root] fn guard<S: Sink>(s: &S, x: &mut MutexGuard<'_, Slot>) { s.take(x); }
        #[root] fn borrow<S: Sink>(s: &S, x: RefMut<'_, Slot>) { s.take(x); }
        #[root] fn field<S: Sink>(s: &S, x: &mut Slot) { s.take(([Guard { inner: x }],)); }
        #[root] fn nested<S: Sink>(s: &S, x: &Vec<RefCell<Slot>>) { s.take(x); }
        #[root] fn either<S: Sink>(s: &S, a: &Slot, b: &mut Slot) { s.take((a, b)); }
        #[root] fn raw<S: Sink>(s: &S, x: *mut Slot) { s.take(x); }
        #[root] fn closure<F: Fn(&mut Slot)>(f: F, x: &mut Slot) { f(x); }
        #[root] fn clean<S: Sink>(s: &S, x: &Slot, y: &mut Vec<u32>, z: &mut String, v: &Vec<Late>, w: &mut dyn Write) {
            s.take(x); s.take(y); s.take(z); s.take(v); s.write(w);
        }
        #[root] fn object<S: Sink>(s: &S, x: &mut Box<dyn Write>) { s.take(x); }
        #[root] fn caller<S: Sink, T>(s: &S, x: &mut T) { s.take(x); }
        "#,
    ));
    for name in [
        "slot", "list", "queue", "boxed", "slice", "cell", "mutex", "guard", "borrow", "field",
        "nested", "either", "raw",
    ] {
        checked
            .root(&format!("crate::{name}<S>"))
            .assert(&[Service::Clock], false, &[]);
    }
    checked
        .root("crate::closure<F>")
        .assert(&[Service::Clock], false, &[]);
    checked.root("crate::clean<S>").assert(&[], false, &[]);
    checked
        .root("crate::object<S>")
        .assert(&[], false, &[UnknownReason::DynamicDispatch]);
    checked.root("crate::caller<S, T>").assert(&[], false, &[]);
    let reports = checked.graph_reports();
    let report = reports
        .iter()
        .find(|r| r.path().as_str() == "crate::caller<S, T>")
        .unwrap();
    let CheckScope::Generic { through_caller } = report.scope() else {
        panic!()
    };
    assert!(through_caller.contains(&CallerOperation::Drop("T".to_owned())));
}

#[test]
fn handed_callback_results_can_lend_storage_without_a_capture() {
    let checked = analyze(&marked(
        r#"
        struct Late;
        impl Drop for Late { fn drop(&mut self) { std::time::Instant::now(); } }
        type Slot = Option<Late>;
        type Callback = fn(&mut Slot) -> &mut Slot;
        fn identity(x: &mut Slot) -> &mut Slot { x }
        const CALLBACK: Callback = identity;
        struct Maker;
        trait Lend {
            type Item;
            fn get<'a>(&self, x: &'a mut Self::Item) -> &'a mut Self::Item;
        }
        impl Lend for Maker {
            type Item = Slot;
            fn get<'a>(&self, x: &'a mut Slot) -> &'a mut Slot { x }
        }
        static OBJECT: &(dyn Lend<Item=Slot> + Sync) = &Maker;
        trait Sink {
            fn take<T>(&self, value: T);
            fn callback<F: FnMut(&mut Slot) -> &mut Slot>(&self, f: F);
            fn loan<T: Lend>(&self, l: T);
            fn supplied<'a, T: 'a, I: Iterator<Item=&'a mut Option<T>>>(&self, i: I);
        }
        #[root] fn function<S: Sink>(s: &S) { s.callback(identity); }
        #[root] fn pointer<S: Sink>(s: &S) { s.take(identity as Callback); }
        #[root] fn constant<S: Sink>(s: &S) { s.take(CALLBACK); }
        #[root] fn associated<S: Sink>(s: &S) { s.loan(Maker); }
        #[root] fn object<S: Sink>(s: &S) { s.take(&Maker as &dyn Lend<Item=Slot>); }
        #[root] fn table<S: Sink>(s: &S) { s.take(OBJECT); }
        #[root] fn item<'a, S: Sink, I: Iterator<Item=&'a mut Slot>>(s: &S, i: I) { s.supplied(i); }
        #[root] fn extend<'a, E: Extend<&'a mut Slot>>(out: &mut E, xs: &'a mut [Slot]) { out.extend(xs.iter_mut()); }
        "#,
    ));
    for name in [
        "function",
        "pointer",
        "constant",
        "associated",
        "object",
        "table",
    ] {
        checked
            .root(&format!("crate::{name}<S>"))
            .assert(&[Service::Clock], false, &[]);
    }
    for path in ["crate::item<S, I>", "crate::extend<E>"] {
        let root = checked.root(path);
        assert!(root.services().contains(&Service::Clock), "{}", root.dump());
    }
}

#[test]
fn handed_recursive_storage_distinguishes_cycles_from_unbounded_growth() {
    let checked = analyze(&marked(
        r#"
        struct Node { next: *const Node }
        struct Growing<T> { value: T, next: *const Growing<(T,)> }
        trait Sink { fn take<T>(&self, t: T); }
        #[root] fn cycle<S: Sink>(s: &S, x: &mut Node) { s.take(x); }
        #[root] fn growing<S: Sink>(s: &S, x: &mut Growing<u8>) { s.take(x); }
    "#,
    ));
    checked.root("crate::cycle<S>").assert(&[], false, &[]);
    checked
        .root("crate::growing<S>")
        .assert(&[], false, &[UnknownReason::HandedOver]);
}

#[test]
fn handed_constants_follow_inheritance_and_caller_ownership() {
    let checked = analyze(&marked(
        r#"
        fn host() { std::time::Instant::now(); }
        struct Token;
        impl Drop for Token { fn drop(&mut self) { host(); } }
        trait Task { const OPS: &'static [fn()]; }
        trait Child: Task {}
        trait Parent { type Next: Child; }
        trait Data { const TOKEN: Token; }
        struct Job;
        impl Task for Job { const OPS: &'static [fn()] = &[host]; }
        impl Child for Job {}
        impl Parent for () { type Next = Job; }
        struct Wrap<T>(T);
        impl<T: Task> Task for Wrap<T> { const OPS: &'static [fn()] = T::OPS; }
        trait Sink {
            fn child<T: Child>(&self, x: T);
            fn parent<T: Parent>(&self, x: T);
            fn task<T: Task>(&self, x: T);
            fn data<T: Data>(&self, x: T);
        }
        #[root] fn inherited<S: Sink>(s: &S) { s.child(Job); }
        #[root] fn nested<S: Sink>(s: &S) { s.parent(()); }
        #[root] fn given<S: Sink, T: Task>(s: &S, t: T) { s.task(t); }
        #[root] fn borrowed<S: Sink, T: Data>(s: &S, t: T) { s.data(t); }
        #[root] fn opaque<S: Sink, T: Task>(s: &S, t: T) { s.task(Wrap(t)); }
        "#,
    ));
    for path in [
        "crate::inherited<S>",
        "crate::nested<S>",
        "crate::borrowed<S, T>",
    ] {
        checked.root(path).assert(&[Service::Clock], false, &[]);
    }
    checked.root("crate::given<S, T>").assert(&[], false, &[]);
    checked
        .root("crate::opaque<S, T>")
        .assert(&[], false, &[UnknownReason::HandedOver]);
}

#[test]
fn handed_thread_local_data_distinguishes_bytes_from_code() {
    let checked = analyze(&marked(
        r#"
        use std::{cell::{Cell, RefCell}, sync::Mutex};
        static BYTES: Mutex<Vec<u8>> = Mutex::new(Vec::new());
        static POINTERS: Mutex<Vec<fn()>> = Mutex::new(Vec::new());
        struct Deferred(u32);
        impl Drop for Deferred { fn drop(&mut self) { let _ = std::time::Instant::now(); } }
        thread_local! {
            static BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
            static NUMBER: Cell<u32> = const { Cell::new(1) };
            static READ_ONLY: fn() = const { pure };
            static DEFERRED: Deferred = const { Deferred(0) };
        }
        fn pure() {}
        trait Sink { fn take<T>(&self, x: T); }
        #[root] fn data<S: Sink>(s: &S) {
            s.take(&BYTES);
            BUFFER.with(|b| s.take(b));
            NUMBER.with(|n| s.take(n.get()));
            DEFERRED.with(|d| s.take(d.0));
        }
        #[root] fn read_only<S: Sink>(s: &S) { READ_ONLY.with(|f| s.take(*f)); }
        #[root] fn mutable<S: Sink>(s: &S) { s.take(&POINTERS); }
        "#,
    ));
    checked.root("crate::data<S>").assert(&[], true, &[]);
    checked.root("crate::read_only<S>").assert(&[], false, &[]);
    checked
        .root("crate::mutable<S>")
        .assert(&[], false, &[UnknownReason::HandedOver]);
}

#[test]
fn an_open_specialization_can_change_an_associated_constant_or_type() {
    let checked = analyze(&marked(
        r#"
        #![feature(specialization)]
        pub trait Pick {
            const CALLBACK: fn();
            type Output: Act;
        }
        pub trait Act {fn act();}
        struct Quiet;
        struct Loud;
        impl Act for Quiet {fn act() {}}
        impl Act for Loud {fn act() {std::time::Instant::now();}}
        struct Wrapper<T>(T);
        impl<T> Pick for Wrapper<T> {
            default const CALLBACK: fn() = Quiet::act;
            default type Output = Quiet;
        }
        impl Pick for Wrapper<u8> {
            const CALLBACK: fn() = Loud::act;
            type Output = Loud;
        }
        #[root] fn constant<T>() { (Wrapper::<T>::CALLBACK)() }
        #[root] fn associated<T>() { <Wrapper<T> as Pick>::Output::act() }
        #[root] fn constant_byte() { constant::<u8>(); }
        #[root] fn associated_byte() { associated::<u8>(); }
    "#,
    ));
    for name in ["constant", "associated"] {
        let open = checked.root(&format!("crate::{name}<T>"));
        assert!(!open.unknowns().is_empty(), "{}", open.dump());
        checked
            .root(&format!("crate::{name}_byte"))
            .assert(&[Service::Clock], false, &[]);
    }
}

#[test]
fn duty_promoted_table_survives_inlining() {
    use bloodlust_checker::{graph::duty::LossReason, policy::MustFinish};

    let workspace = Workspace::new();
    let source = Source {
        name: "sample",
        package: "sample",
        text: r#"
            use std::thread::JoinHandle;
            fn lose<T>() { drop(None::<T>); }
            #[inline(always)]
            fn callbacks<T>() -> &'static [fn(); 1] { &[lose::<T> as fn()] }
            pub fn expose() -> &'static [fn(); 1] { callbacks::<JoinHandle<()>>() }
        "#,
        dependencies: &[],
        is_inlined: true,
    };
    let result = workspace.compile(&source, |tcx| {
        duties::check(tcx, &BTreeSet::from([MustFinish::JoinHandle]), false)
            .unwrap()
            .unwrap()
    });
    let losses = result.findings();
    assert!(
        losses
            .iter()
            .any(|loss| loss.function.contains("::lose::<") && loss.reason == LossReason::Dropped),
        "{losses:#?}"
    );
}

#[path = "tests/facts.rs"]
mod facts;
