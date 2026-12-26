//! Compiles real crates with the pinned compiler and inspects the graphs built from their MIR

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
    graph::{
        Edge, EdgeKind, EdgePath, Fact, Graph, Node, NodeBody, Observation, UnknownDimension,
        UnknownReason,
    },
    policy::{AllocationPolicy, FeatureSet, Profile, Service, Target, TargetKind},
    report::{Assumption, BuildIdentity, DriverReport, DriverRequest, GraphSize},
};
use rustc_driver::{Callbacks, Compilation};
use rustc_interface::interface::{Compiler, Config};
use rustc_middle::ty::TyCtxt;

use super::{
    Analysis, DriverError, build_graph, marker, rules, runtime,
    walk::ExpansionLimits,
    wrapper::{self, CargoUnit, Invocation, Unit, UnitOptions},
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
        if let Unit::Selected(request) = &self.unit {
            marker::namespace(&request.run_id);
            marker::register(config);
        }
    }

    fn after_analysis<'tcx>(&mut self, compiler: &Compiler, tcx: TyCtxt<'tcx>) -> Compilation {
        assert!(tcx.dcx().has_errors().is_none());
        if let Unit::Runtime(candidate) = &mut self.unit {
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
        let file = self.0.join(format!("{}.rs", source.name));
        fs::write(&file, source.text).unwrap();

        self.compile_file(&file, source, &["--edition=2024".into()], inspect)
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
        args.extend(wrapper::TARGET_FLAGS.map(str::to_owned));
        if source.is_inlined {
            args.extend(["-Zmir-opt-level=3", "-Zinline-mir=yes"].map(str::to_owned));
        }

        // only the selected unit enables the attribute namespace
        let cargo = CargoUnit {
            package: Some(source.package.to_owned()),
            version: Some(env!("CARGO_PKG_VERSION").to_owned()),
            is_primary: source.name == "sample",
        };
        let mut selected = request(TargetKind::Lib, self.0.join("report.json"));
        selected.package = "sample".parse().unwrap();
        selected.target.name = "sample".parse().unwrap();
        let options =
            UnitOptions::parse(&args[1..].iter().map(OsString::from).collect::<Vec<_>>()).unwrap();
        let unit = Unit::classify(&options, &cargo, Some(selected)).unwrap();
        let mut callbacks = Inspect {
            unit,
            inspect: Some(inspect),
            result: None,
        };
        rustc_driver::compiler_entrypoint(&args, &mut callbacks);
        if let Unit::Runtime(candidate) = callbacks.unit {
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
        rustc_driver::compiler_entrypoint(&args, &mut rustc_driver::TimePassesCallbacks::default());
        self.0.join("libbloodlust_macros.so")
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

    fn runtime(&self) {
        let flags = [
            "--edition=2024".into(),
            format!("--extern=bloodlust_macros={}", self.attribute().display()),
        ];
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
    workspace
        .compile(source, |tcx| {
            build_graph(tcx, limits).map_err(|error: DriverError| error.to_string())
        })
        .map(Checked)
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

struct Checked(Analysis);

/// Everything reachable from one root
struct Reached<'a> {
    graph: &'a Graph,
    nodes: Vec<&'a Node>,
}

impl Checked {
    fn root(&self, path: &str) -> Reached<'_> {
        let graph = &self.0.graph;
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
        let roots = self.0.graph.roots();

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
        let unknowns = bodies.chain(observed).collect::<BTreeSet<_>>();
        assert!(
            unknowns
                .iter()
                .all(|unknown| unknown.dimension == UnknownDimension::Both)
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
                let line = edge.site.as_ref().map_or(0, |site| site.line.get());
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
const MARK: &str = r#"#[bloodlust_check_run_1::v1(schema = 1, effects(), alloc = "none")]"#;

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
    let unbound = Workspace::new().compile(&source, rules::unbound_paths);

    assert_eq!(unbound, Vec::<&str>::new());
}

#[test]
fn markers_become_roots_even_when_unused() {
    let checked = analyze(
        r#"
        #[bloodlust_check_run_1::v1(schema = 1, effects(clock, fs), alloc = "unlimited")]
        fn unused_private() {}

        pub mod scene {
            #[bloodlust_check_run_1::v1(bytes = 4096, alloc = "limited", effects(), allocations = 4, schema = 1)]
            pub fn draw() {
                #[bloodlust_check_run_1::v1(schema = 1, effects(), alloc = "none")]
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
            "crate::scene::draw::nested",
            "crate::unused_private"
        ]
    );

    let roots = checked.0.graph.roots();
    let contract = |path: &str| {
        let root = roots.iter().find(|root| root.path.as_str() == path);
        root.unwrap().contract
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
            r#"schema = 2, effects(), alloc = "none""#,
            "marker schema 2 is not supported",
        ),
        (r#"effects(), alloc = "none""#, "field `schema` is missing"),
        (
            r#"schema = 1, alloc = "none""#,
            "field `effects` is missing",
        ),
        ("schema = 1, effects()", "field `alloc` is missing"),
        (
            r#"schema = 1, schema = 1, effects(), alloc = "none""#,
            "field `schema` is repeated",
        ),
        (
            r#"schema = 1, effects(), alloc = "none", extra = 1"#,
            "unknown field `extra`",
        ),
        (
            r#"schema = 1, effects(gpu), alloc = "none""#,
            "`gpu` is not a valid service",
        ),
        (
            r#"schema = 1, effects(fs, fs), alloc = "none""#,
            "service `fs` is listed more than once",
        ),
        (
            r#"schema = 1, effects(), alloc = "some""#,
            "allocation kind `some` is not supported",
        ),
        (
            r#"schema = 1, effects(), alloc = "none", bytes = 1"#,
            "cannot have numeric limits",
        ),
        (
            r#"schema = 1, effects(), alloc = "limited""#,
            "needs `allocations`, `bytes` or both",
        ),
        (
            r#"schema = 1, effects(), alloc = "limited", bytes = 1u64"#,
            "unsuffixed decimal",
        ),
        (
            r#"schema = 1, effects(), alloc = "limited", bytes = 0x10"#,
            "unsuffixed decimal",
        ),
        (
            r#"schema = 1, effects(), alloc = "limited", bytes = 18446744073709551616"#,
            "unsuffixed decimal",
        ),
        (r#"schema = 1 effects(), alloc = "none""#, "expected `,`"),
    ];
    for (fields, expected) in cases {
        let error = try_analyze(&format!(
            "#[bloodlust_check_run_1::v1({fields})] fn draw() {{}}"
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
            "#[bloodlust_check_run_1::v2()] fn draw() {}".to_owned(),
            "unknown attribute `v2`",
        ),
        (
            "#[bloodlust_check_run_1::v1] fn draw() {}".to_owned(),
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
fn unsupported_items_stay_visible_as_failed_roots() {
    let checked = analyze(&marked(
        r#"
        pub struct Scene;
        impl Scene { #[root] pub fn associated() {} #[root] pub fn method(&self) {} }
        pub trait Draw { #[root] fn required(); #[root] fn provided() {} }
        #[root] fn generic<T>(_: T) {}
        #[root] fn constant<const N: usize>() {}
        #[root] fn anonymous(_: impl Copy) {}
        #[root] async fn suspended() {}
        #[root] unsafe fn unchecked() {}
        #[root] extern "C" fn foreign() {}
        #[root] const fn evaluated() {}
        #[root] struct Data;
        #[root] fn lifetimes<'a>(a: &'a str, _: &str) -> &'a str { a }
        "#,
    ));
    let unsupported = [
        "crate::Scene::associated",
        "crate::Scene::method",
        "crate::Draw::required",
        "crate::Draw::provided",
        "crate::generic",
        "crate::constant",
        "crate::anonymous",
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
    assert_eq!(checked.paths().len(), unsupported.len() + 1);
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
    let site = edges(root.node("sample::shade"))[0].site.clone().unwrap();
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
    assert!(checked.0.assumptions.contains(&Assumption::PanicMachinery));
    assert!(
        checked
            .0
            .assumptions
            .contains(&Assumption::AllocatorInternals)
    );
    assert!(
        !checked
            .0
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
        #[bloodlust_check_run_1::v1(schema = 1, effects(), alloc = "none")] pub fn own_contract() {}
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
    let caught = checked.root("crate::caught").unknowns();
    assert!(caught.contains(&UnknownReason::FunctionPointer));
    for path in ["crate::lazy_local", "crate::constant_local"] {
        assert!(
            checked
                .root(path)
                .unknowns()
                .contains(&UnknownReason::TlsInit),
            "{path}"
        );
    }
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

    let workspace = Workspace::new();
    workspace.runtime();
    let checked = analyze_with(&workspace, &consumer, &["bloodlust"]);
    let plain = checked.root("crate::plain");
    plain.assert(&[], false, &[]);
    assert_eq!(
        plain.rules(),
        BTreeSet::from(["meter::enter-budget", "meter::budget-guard-drop"])
    );
    assert!(
        checked
            .0
            .assumptions
            .contains(&Assumption::MeterInstrumentation)
    );
    assert_eq!(checked.root("crate::destructor").services(), [Service::Env]);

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
        workspace.compile_runtime(&flags, |_| ());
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
                    .0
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
    workspace.compile_runtime(&["--edition=2021".into(), macros.clone()], |_| ());
    assert!(!runtime::verified([&metadata].into_iter()));
    workspace.compile_runtime(
        &["--edition=2024".into(), macros, "--cfg=test".into()],
        |_| (),
    );
    assert!(!runtime::verified([&metadata].into_iter()));

    workspace.dependency(
        "bloodlust_macros",
        "bloodlust-macros",
        "pub fn contract() {}",
    );
    let library = workspace.metadata("bloodlust_macros");
    workspace.compile_runtime(
        &[
            "--edition=2024".into(),
            format!("--extern=bloodlust_macros={}", library.display()),
        ],
        |_| (),
    );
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
            package: Some(name.into()),
            version: version.map(str::to_owned),
            is_primary: false,
        };
        let request = request(TargetKind::Lib, PathBuf::from("/run/report.json"));
        let unit = Unit::classify(&options, &cargo, Some(request)).unwrap();
        assert_eq!(matches!(unit, Unit::Runtime(_)), expected, "{cargo:?}");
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
    assert_eq!(checked.0.graph.nodes().len(), 3);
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
            package: Some(package.to_owned()),
            version: None,
            is_primary,
        };
        let request = request(TargetKind::Bin, PathBuf::from("/run/report.json"));
        match Unit::classify(&options, &cargo, Some(request)).unwrap() {
            Unit::Forward => Kind::Forward,
            Unit::Selected(_) => Kind::Selected,
            Unit::Dependency => Kind::Dependency,
            Unit::Runtime(_) => panic!("unexpected runtime"),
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
    assert!(Unit::classify(&options, &CargoUnit::default(), None).is_err());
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

    let target = invocation.command(&wrapper::TARGET_FLAGS);
    assert!(target.get_args().eq([
        "--crate-name=frame_demo",
        "-Zalways-encode-mir",
        "-Zmir-opt-level=0",
        "-Zinline-mir=no"
    ]));
    assert_eq!(request(&target), Some(None));

    // the inherited value is removed, not merely left alone
    let host = invocation.command(&[]);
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
        compiler_commit: "ac8310ba643a3796cbe77d2e06944d7c8513999f".parse().unwrap(),
        host: request.host,
        features: FeatureSet::default(),
        profile: request.profile,
    };
    let size = GraphSize::default();
    let report = DriverReport::new(build, Vec::new(), BTreeSet::new(), size).unwrap();

    super::write_report(&path, &report).unwrap();
    let written = fs::read(&path).unwrap();
    assert_eq!(
        serde_json::from_slice::<DriverReport>(&written).unwrap(),
        report
    );
    let error = super::write_report(&path, &report).unwrap_err();
    assert!(error.to_string().starts_with("cannot create the report"));
    assert_eq!(fs::read(&path).unwrap(), written);
}
