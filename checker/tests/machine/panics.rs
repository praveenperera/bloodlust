//! Answers about panics, compared with the panics that start when the programs run

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    process::Command,
    sync::atomic::{AtomicU64, AtomicUsize, Ordering},
    thread,
};

use bloodlust_checker::machine::{Artifact, EntryPanic, EvidenceError, GapReason, PanicAnswer};
use object::{Object, ObjectSegment, ObjectSymbol, SymbolFlags, elf};

use crate::{
    forge,
    harness::{Built, Workspace, clean, source, toolchain},
    programs, section,
};

/// Expected answer about one control in an optimized program
enum Expected {
    /// Nothing starts a panic
    Pass,
    /// Text of the source line that a finding names
    At(&'static str),
    /// Finding whose line is not known
    Finding,
    Unknown(GapReason),
}

use Expected::{At, Finding, Pass, Unknown};

fn import(name: &str) -> Expected {
    Unknown(GapReason::Import(name.to_owned()))
}

fn controls() -> Vec<(&'static str, Expected)> {
    vec![
        ("kernel", At("inside raw")),
        ("twice", At("panic!(\"helper\")")),
        ("located", At("called from {at}")),
        ("located_known", At("called from {at}")),
        ("located_both", At("choose(n)")),
        ("filled", At("panic!(\"filled\")")),
        ("explicit", At("panic!(\"three\")")),
        ("explicit_not", Pass),
        ("formatted", At("assert!(n < 1000")),
        ("unwrapped", At("option(n).unwrap()")),
        ("unwrapped_not", Pass),
        ("expected", At("expect(\"a byte\")")),
        ("expected_not", Pass),
        ("index", At("[n as usize]")),
        ("index_not", Pass),
        ("index_masked", Pass),
        ("range", At("[1..n as usize]")),
        ("range_not", Pass),
        ("boundary", Finding),
        ("boundary_not", Pass),
        ("division", At("1000 / n")),
        ("division_not", Pass),
        ("arithmetic", At("n.strict_add(1)")),
        ("arithmetic_not", Pass),
        ("copied", At("copy_from_slice")),
        ("copied_not", Pass),
        ("payload", At("panic_any")),
        ("resumed", Finding),
        ("dropped", At("assert_ne!")),
        ("dropped_not", Pass),
        ("callback", At("|n| 7 / n")),
        ("callback_not", Pass),
        ("aborted", At("7 / n")),
        ("aborted_not", Pass),
        ("caught", At("7 / black_box(n)")),
        ("caught_not", Pass),
        ("recursion", At("7 / black_box(n - n)")),
        ("recursion_not", Pass),
        ("mutual", At("WORDS[n as usize / 16]")),
        ("mutual_not", Pass),
        ("borrowed", At("black_box(&cell).borrow()")),
        ("borrowed_not", Pass),
        ("library_copy", Pass),
        ("library_other", import("getpagesize")),
        ("library_math", Pass),
        ("library_math_other", import("atan2")),
        ("pointer", Unknown(GapReason::IndirectCall)),
        ("pointer_and_panic", At("7 / unsafe")),
        ("import_first", Unknown(GapReason::IndirectCall)),
        ("import_second", Unknown(GapReason::IndirectCall)),
        ("import_with_offset", Unknown(GapReason::IndirectCall)),
        ("stopped", import("abort")),
        ("illegal", Unknown(GapReason::Trap)),
        ("breakpoint", Unknown(GapReason::Instruction("int3".into()))),
        ("allocated", Finding),
        ("allocated_not", Pass),
        ("within_capacity", Finding),
        ("counted", Unknown(GapReason::Trap)),
        ("written", Unknown(GapReason::IndirectCall)),
    ]
}

/// Ways to compile the controls after the first one, which has the exact answers
const BUILDS: [&[&str]; 7] = [
    &["-Copt-level=0"],
    &["-Copt-level=1", "-Ccodegen-units=16"],
    &["-Copt-level=3", "-Clto=thin", "-Ccodegen-units=1"],
    &["-Copt-level=3", "-Clto=fat", "-Cpanic=abort"],
    &["-Copt-level=0", "-Cpanic=abort"],
    &["-Copt-level=2", "-Crelocation-model=static"],
    &["-Copt-level=2", "-Ctarget-feature=+crt-static"],
];

/// Runs one function in a process of its own and returns the position of the first panic of each call
///
/// Cleaning up after it can start another one, which the first one already includes.
/// With `panic = "abort"` the first one ends the process
fn panics_of(built: &Built, name: &str) -> Vec<String> {
    let mut command = Command::new(&built.program);
    let library = toolchain().join("lib/rustlib/x86_64-unknown-linux-gnu/lib");
    let output = clean(&mut command)
        .env("LD_LIBRARY_PATH", library)
        .arg(name)
        .output()
        .unwrap();
    let text = str::from_utf8(&output.stdout).unwrap();
    let panics = text
        .split("call\n")
        .filter_map(|call| call.lines().find_map(|line| line.strip_prefix("panic ")))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    assert!(
        text.ends_with("done\n") || !panics.is_empty(),
        "{name} in {:?}: {output:?}",
        built.program
    );

    panics
}

/// Requires that no function with a pass starts a panic, and that a finding with all of its lines
/// has each line that the program printed
///
/// Returns the number of functions that did
fn require_no_wrong_pass(built: &Built, answers: &BTreeMap<String, EntryPanic>) -> usize {
    let mut count = 0;
    for (name, EntryPanic { answer, .. }) in answers {
        let started = panics_of(built, name);
        count += usize::from(!started.is_empty());
        let context = format!("{name} in {:?}: {started:?}, {answer:?}", built.program);
        match answer {
            PanicAnswer::Conditional { .. } => {
                panic!("unexpected conditional result for plain no_panic")
            }
            PanicAnswer::Absent => assert!(started.is_empty(), "{context}"),
            PanicAnswer::Possible { sites, total, gap } => {
                let is_complete = *total == sites.len() && gap.is_none();
                if !is_complete || sites.iter().any(|site| site.sources.is_empty()) {
                    continue;
                }
                let lines = sites
                    .iter()
                    .flat_map(|site| &site.sources)
                    .map(|line| format!("{}:{}:{}", line.file, line.line, line.column))
                    .collect::<BTreeSet<_>>();
                let missing = started
                    .iter()
                    .filter(|line| !lines.contains(*line))
                    .collect::<BTreeSet<_>>();
                assert!(missing.is_empty(), "missing {missing:?}, {context}");
            }
            PanicAnswer::Unknown(_) => {}
        }
    }

    count
}

#[test]
fn pairs_with_and_without_a_panic() {
    let workspace = Workspace::new("panicking");
    let source = source("panicking.rs");
    let controls = controls();
    let text = fs::read_to_string(&source).unwrap();
    let lines = text.lines().collect::<Vec<_>>();

    let built = workspace.compile("optimized", &source, &["-Copt-level=2"]);
    let answers = built.panics();
    assert_eq!(answers.len(), controls.len());
    for (name, expected) in &controls {
        let answer = &answers[*name].answer;
        match (expected, answer) {
            (Pass, PanicAnswer::Absent) | (Finding, PanicAnswer::Possible { .. }) => {}
            (Unknown(reason), PanicAnswer::Unknown(gap)) if gap.reason == *reason => {}
            (At(part), PanicAnswer::Possible { sites, .. }) => {
                let is_named = sites.iter().flat_map(|site| &site.sources).any(|source| {
                    source.file.ends_with("panicking.rs")
                        && lines[source.line.get() as usize - 1].contains(part)
                });
                assert!(is_named, "{name}: {sites:?}");
            }
            _ => panic!("{name}: {answer:?}"),
        }
    }
    require_line(&answers["located_both"].answer, &text, "called from {at}");
    for (name, count) in [("located", 1), ("located_known", 1), ("located_both", 2)] {
        let answer = &answers[name].answer;
        assert!(
            matches!(answer, PanicAnswer::Possible { sites, .. } if sites.len() == 1 && sites[0].sources.len() == count),
            "{name}: {answer:?}"
        );
    }
    let twice = &answers["twice"].answer;
    assert!(
        matches!(twice, PanicAnswer::Possible { total: 1, sites, .. } if sites.len() == 1),
        "{twice:?}"
    );
    let kernel = &answers["kernel"].answer;
    require_line(kernel, &text, "after raw");
    assert!(
        matches!(kernel, PanicAnswer::Possible { total: 2, gap: Some(gap), .. }
        if gap.reason == GapReason::Instruction("syscall".into())),
        "{kernel:?}"
    );
    let started = require_no_wrong_pass(&built, &answers);
    // each function that is expected to panic does, so none of the controls is empty
    let expected = controls
        .iter()
        .filter(|(_, expected)| matches!(expected, At(_) | Finding));
    // a failed allocation and a missing capacity cannot be arranged. Two functions panic behind a
    // call that the reader cannot follow
    let (not_arranged, behind_a_gap) = (2, 2);
    assert_eq!(started, expected.count() - not_arranged + behind_a_gap);

    thread::scope(|scope| {
        for (index, flags) in BUILDS.iter().enumerate() {
            let (workspace, source) = (&workspace, &source);
            scope.spawn(move || {
                let built = workspace.compile(&format!("other-{index}"), source, flags);
                let answers = built.panics();
                assert_eq!(
                    require_no_wrong_pass(&built, &answers),
                    started,
                    "{flags:?}"
                );
                for name in ["explicit_not", "index_not", "caught_not", "arithmetic_not"] {
                    // without optimization the standard library checks its own arguments
                    if flags[0] != "-Copt-level=0" || name.starts_with("explicit") {
                        let answer = &answers[name].answer;
                        assert_eq!(*answer, PanicAnswer::Absent, "{flags:?} {name}");
                    }
                }
            });
        }
    });
}

/// Ways to compile the generated programs
const FLAGS: [&[&str]; 8] = [
    &["-Copt-level=0"],
    &["-Copt-level=1", "-Coverflow-checks=on"],
    &["-Copt-level=2", "-Ccodegen-units=1"],
    &["-Copt-level=3", "-Clto=fat", "-Cpanic=abort"],
    &["-Copt-level=3", "-Clto=thin", "-Ccodegen-units=8"],
    &["-Copt-level=3", "-Ctarget-cpu=x86-64-v3"],
    &[
        "-Copt-level=2",
        "-Crelocation-model=static",
        "-Cstrip=symbols",
    ],
    &["-Copt-level=s", "-Coverflow-checks=on", "-Cpanic=abort"],
];

const SEEDS: u64 = 4;

#[test]
fn generated_functions_with_a_pass_never_panic() {
    let workspace = Workspace::new("risky");
    let next = AtomicU64::new(0);
    let passes = FLAGS.map(|_| AtomicUsize::new(0));
    let [started, findings, unknown] = [const { AtomicUsize::new(0) }; 3];
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                loop {
                    let number = next.fetch_add(1, Ordering::Relaxed);
                    let kind = number as usize % FLAGS.len();
                    let seed = number / FLAGS.len() as u64;
                    if seed >= SEEDS {
                        return;
                    }
                    let name = format!("seed-{seed}-{kind}");
                    let path = workspace.path(&format!("{name}.rs"));
                    fs::write(&path, programs::risky(number)).unwrap();
                    let built = workspace.compile(&name, &path, FLAGS[kind]);
                    let answers = built.panics();
                    assert_eq!(answers.len(), programs::RISKY);
                    if kind == 2 {
                        let tail = &answers[&format!("f{}", programs::RISKY - 1)].answer;
                        assert!(
                            matches!(tail, PanicAnswer::Possible { total: 1, gap: Some(gap), .. }
                            if gap.reason == GapReason::IndirectCall),
                            "{name}: {tail:?}"
                        );
                    }
                    let count = require_no_wrong_pass(&built, &answers);
                    started.fetch_add(count, Ordering::Relaxed);
                    for panic in answers.values() {
                        let counter = match panic.answer {
                            PanicAnswer::Conditional { .. } => {
                                panic!("unexpected conditional result for plain no_panic")
                            }
                            PanicAnswer::Absent => &passes[kind],
                            PanicAnswer::Possible { .. } => &findings,
                            PanicAnswer::Unknown(_) => &unknown,
                        };
                        counter.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
        }
    });
    let passes = passes.map(AtomicUsize::into_inner);
    let [started, findings, unknown] = [started, findings, unknown].map(AtomicUsize::into_inner);
    let total = programs::RISKY * SEEDS as usize;
    println!(
        "passes per kind of build: {passes:?} of {total}, findings {findings}, unknown {unknown}, functions with a panic {started}"
    );
    // a reader that knows nothing would also have no wrong pass, and one that refuses everything
    // would have as many findings
    assert!(
        passes[1..].iter().all(|&count| count >= total / 4),
        "{passes:?}"
    );
    assert!(started >= total, "{started}");
}

/// Compiles a program from its text
fn program(workspace: &Workspace, name: &str, text: &str, flags: &[&str]) -> Built {
    let path = workspace.path(&format!("{name}.rs"));
    fs::write(&path, text).unwrap();

    workspace.compile(name, &path, flags)
}

/// Requires a finding that names a line with this text
fn require_line(answer: &PanicAnswer, text: &str, part: &str) {
    let PanicAnswer::Possible { sites, .. } = answer else {
        panic!("{part}: {answer:?}");
    };
    let lines = text.lines().collect::<Vec<_>>();
    let mut sources = sites.iter().flat_map(|site| &site.sources);
    assert!(
        sources.any(|line| lines[line.line.get() as usize - 1].contains(part)),
        "{part}: {sites:?}"
    );
}

/// Memory functions, an allocator and panic items that are not the ones their names promise
#[test]
fn names_that_promise_too_much() {
    const COPY: &str = r#"
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn memcpy(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
            if n == 77 { panic!("own copy") }
            for i in 0..n { unsafe { to.add(i).write_volatile(from.add(i).read()) } }
            to
        }"#;
    const COPIES: &str = r#"
        #[entry] #[inline(never)] fn copies(n: u64) -> u64 {
            let from = [n as u8; 100];
            let mut to = [0; 100];
            let n = n as usize % 101;
            to[..n].copy_from_slice(&std::hint::black_box(&from)[..n]);
            u64::from(to[7])
        }
        fn main() { println!("{}", copies(std::hint::black_box(50))); }"#;
    const ALLOCATOR: &str = r#"
        use std::alloc::{GlobalAlloc, Layout, System};
        struct Own;
        unsafe impl GlobalAlloc for Own {
            unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
                if layout.size() == 4096 { panic!("own allocator") }
                unsafe { System.alloc(layout) }
            }
            unsafe fn dealloc(&self, at: *mut u8, layout: Layout) { unsafe { System.dealloc(at, layout) } }
        }
        #[global_allocator] static OWN: Own = Own;"#;
    const RESERVES: &str = r#"
        #[entry] #[inline(never)] fn reserves(n: u64) -> u64 {
            let mut bytes = Vec::<u8>::new();
            bytes.try_reserve_exact(n as usize).map_or(0, |()| std::hint::black_box(&bytes).capacity() as u64)
        }
        fn main() { println!("{}", reserves(std::hint::black_box(50))); }"#;
    const NAMES: &str = r#"
        #[unsafe(export_name = "_ZN4core9panicking9panic_fmt17h0123456789abcdefE")]
        #[inline(never)] fn friendly(n: u64) -> u64 { std::hint::black_box(n) ^ 1 }
        #[unsafe(export_name = "harmless")] #[inline(never)] fn harmful(n: u64) { panic!("{n}") }
        #[entry] #[inline(never)] fn calls_friendly(n: u64) -> u64 { friendly(n) }
        #[entry] #[inline(never)] fn calls_harmful(n: u64) -> u64 { if n == 5 { harmful(n) } n }
        fn main() { println!("{}", calls_friendly(1) + calls_harmful(1)); }"#;
    const UNWINDER: &str = r#"
        unsafe extern "C-unwind" { fn _Unwind_RaiseException(exception: *mut [u64; 8]) -> i32; }
        #[entry] #[inline(never)] fn raises(n: u64) -> u64 {
            let mut exception = [0; 8];
            if n == 5 { unsafe { _Unwind_RaiseException(&mut exception) as u64 } } else { n }
        }
        fn main() { println!("{}", raises(1)); }"#;
    // the older version of a reviewed name can call `matherr` of the program
    const OLDER: &str = r#"
        #[unsafe(no_mangle)] pub extern "C" fn matherr(_: *mut u8) -> i32 { 0 }
        std::arch::global_asm!(".symver older_exp, exp@GLIBC_2.2.5");
        unsafe extern "C" { safe fn older_exp(n: f64) -> f64; }
        #[entry] #[inline(never)] fn older(n: f64) -> f64 { older_exp(n) + 1.0 }
        #[entry] #[inline(never)] fn newer(n: f64) -> f64 { n.exp() + 1.0 }
        fn main() { println!("{}", older(1.0) + newer(1.0)); }"#;

    let workspace = &Workspace::new("names");
    let library = workspace.path("libshim.so");
    fs::write(workspace.path("shim.rs"), COPY).unwrap();
    let output = clean(&mut Command::new(toolchain().join("bin/rustc")))
        .arg(workspace.path("shim.rs"))
        .args(["--crate-type", "cdylib", "--edition", "2024", "-O", "-o"])
        .arg(&library)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let search = &format!("-L{}", workspace.path("").display());
    let interposed = &format!("#[link(name = \"shim\")] unsafe extern \"C\" {{}} {COPIES}");

    let [own, system] = [ALLOCATOR, ""].map(|allocator| format!("{allocator}\n{RESERVES}"));
    let copies = &format!("{COPY}\n{COPIES}");
    thread::scope(|scope| {
        let builds: [&[&str]; 3] = [
            &["-Copt-level=2"],
            &["-Copt-level=2", "-Clink-arg=-rdynamic"],
            &["-Copt-level=3", "-Clto=fat"],
        ];
        for (index, flags) in builds.into_iter().enumerate() {
            scope.spawn(move || {
                let built = program(workspace, &format!("copy-{index}"), copies, flags);
                require_line(&built.panics()["copies"].answer, copies, "own copy");
            });
        }
        scope.spawn(|| {
            let flags = ["-Copt-level=2", "-Cprefer-dynamic"];
            let built = program(workspace, "dynamic", copies, &flags);
            let PanicAnswer::Unknown(gap) = &built.panics()["copies"].answer else {
                panic!("the start of a panic is in a library");
            };
            let is_start =
                matches!(&gap.reason, GapReason::Import(name) if name.contains("panic_fmt"));
            assert!(is_start, "{gap}");
        });
        scope.spawn(|| {
            let built = program(workspace, "copy", COPIES, &["-Copt-level=2"]);
            assert_eq!(built.panics()["copies"].answer, PanicAnswer::Absent);
        });
        scope.spawn(|| {
            let built = program(
                workspace,
                "interposed",
                interposed,
                &["-Copt-level=2", search],
            );
            let PanicAnswer::Unknown(gap) = &built.panics()["copies"].answer else {
                panic!("a library of the program has reviewed names");
            };
            assert_eq!(gap.reason, GapReason::Import("memcpy".to_owned()));
        });
        scope.spawn(|| {
            let built = program(workspace, "own", &own, &["-Copt-level=2"]);
            require_line(&built.panics()["reserves"].answer, &own, "own allocator");
        });
        scope.spawn(|| {
            let built = program(workspace, "system", &system, &["-Copt-level=2"]);
            assert_eq!(built.panics()["reserves"].answer, PanicAnswer::Absent);
        });
        scope.spawn(|| {
            let built = program(workspace, "imitated", NAMES, &["-Copt-level=2"]);
            let answers = built.panics();
            assert_eq!(answers["calls_friendly"].answer, PanicAnswer::Absent);
            require_line(&answers["calls_harmful"].answer, NAMES, "harmful(n: u64) {");
        });
        scope.spawn(|| {
            let flags = ["-Copt-level=2", "-Clink-arg=-rdynamic"];
            let built = program(workspace, "older", OLDER, &flags);
            let file = object::File::parse(&*built.bytes).unwrap();
            assert!(
                file.dynamic_symbols()
                    .any(|symbol| symbol.name() == Ok("matherr") && !symbol.is_undefined())
            );
            let answers = built.panics();
            assert_eq!(answers["newer"].answer, PanicAnswer::Absent);
            let PanicAnswer::Unknown(gap) = &answers["older"].answer else {
                panic!("another version of a reviewed name is not reviewed");
            };
            assert_eq!(gap.reason, GapReason::Import("exp".to_owned()));
        });
        for (index, flags) in [
            &["-Copt-level=2"][..],
            &["-Copt-level=2", "-Ctarget-feature=+crt-static"],
        ]
        .into_iter()
        .enumerate()
        {
            scope.spawn(move || {
                let built = program(workspace, &format!("unwinder-{index}"), UNWINDER, flags);
                let answer = &built.panics()["raises"].answer;
                assert_ne!(*answer, PanicAnswer::Absent);
            });
        }
    });
}

/// Optimization can copy a short handler into its callers, where nothing shows that it was one
#[test]
fn programs_with_their_own_panic_handler() {
    const TEXT: &str = r#"
        #![no_std]
        #![no_main]
        #[link(name = "c")] unsafe extern "C" {}
        #[unsafe(no_mangle)] extern "C" fn rust_eh_personality() {}
        #[panic_handler] fn handler(_: &core::panic::PanicInfo) -> ! { loop {} }
        #[entry] #[inline(never)] fn assumes(n: u64) -> u64 {
            unsafe { core::hint::assert_unchecked(n != 5) };
            n ^ 1
        }
        #[entry] #[inline(never)] fn divides(n: u64) -> u64 { 7 / n }
        #[entry] #[inline(never)] fn adds(n: u64) -> u64 { n ^ 1 }
        #[unsafe(no_mangle)] extern "C" fn main(n: i32) -> i32 {
            (assumes(n as u64) + divides(n as u64) + adds(n as u64)) as i32
        }"#;
    let workspace = Workspace::new("handler");
    for (index, flags) in [
        &["-Copt-level=0"][..],
        &["-Copt-level=2"],
        &["-Copt-level=3", "-Clto=fat"],
    ]
    .into_iter()
    .enumerate()
    {
        let flags = [flags, &["-Cpanic=abort", "-Cdebug-assertions=on"]].concat();
        let built = program(&workspace, &format!("handler-{index}"), TEXT, &flags);
        let answers = built.panics();
        assert_eq!(answers.len(), 3);
        for (name, EntryPanic { answer, .. }) in answers {
            let PanicAnswer::Unknown(gap) = answer else {
                panic!("{name}: {answer:?}");
            };
            assert_eq!(gap.reason, GapReason::PanicHandler, "{name}");
        }
    }
}

/// The names of the panic items are for people, and their addresses only find more
#[test]
fn stripped_and_forged_executables() {
    let workspace = Workspace::new("forged");
    let source = source("panicking.rs");
    let compile = |name: &str, strip: &str| {
        let flags = ["-Copt-level=2", "-Crelocation-model=static", strip];
        workspace.compile(name, &source, &flags)
    };
    let built = compile("named", "-Cstrip=none");
    let stripped = compile("stripped", "-Cstrip=symbols");
    let kinds = |built: &Built| {
        built
            .panics()
            .into_iter()
            .map(|(name, EntryPanic { answer, .. })| match answer {
                PanicAnswer::Conditional { .. } => {
                    panic!("unexpected conditional result for plain no_panic")
                }
                PanicAnswer::Absent => (name, None, None, 0),
                PanicAnswer::Unknown(gap) => (name, Some(gap.reason), None, 0),
                PanicAnswer::Possible { sites, total, gap } => {
                    let lines = sites.into_iter().map(|site| site.sources);
                    let reason = gap.map(|gap| gap.reason);
                    (name, reason, Some(lines.collect::<Vec<_>>()), total)
                }
            })
            .collect::<Vec<_>>()
    };
    let known = kinds(&built);
    assert_eq!(kinds(&stripped), known);

    // the panic items have the last slots of the table
    let table = section(&built.bytes, "bloodlust_entries").start;
    let word = |offset: usize| {
        let bytes = built.bytes[offset..offset + 8].try_into().unwrap();
        u64::from_le_bytes(bytes)
    };
    let count = word(table + 40) as usize;
    let place = word(table + 48);
    let file = object::File::parse(&*built.bytes).unwrap();
    let slots = file.segments().find_map(|segment| {
        let start = place.checked_sub(segment.address())?;
        let (offset, size) = segment.file_range();
        (start < size).then(|| (offset + start) as usize)
    });
    let slots = slots.unwrap();
    let starts = slots + 8 * (count - 4)..slots + 8 * count;
    let harmless = word(slots + 8);
    for address in [harmless, 0] {
        let forged = forge(&built, |bytes| {
            for slot in bytes[starts.clone()].as_chunks_mut::<8>().0 {
                *slot = address.to_le_bytes();
            }
        });
        let answers = match Artifact::open(&forged.bytes, &forged.records) {
            Ok(_) => forged.panics(),
            Err(EvidenceError::Table(_)) => continue,
            Err(error) => panic!("{error}"),
        };
        for (name, reason, lines, _) in &known {
            let answer = &answers[name].answer;
            let could_pass = reason.is_none() && lines.is_none();
            assert!(
                could_pass || *answer != PanicAnswer::Absent,
                "{name}: a panic is only known by the address of its start"
            );
        }
    }

    let mut renamed = built.records.clone();
    renamed[0].build.panic_starts.pop();
    let opened = Artifact::open(&built.bytes, &renamed).map(|_| ());
    assert!(
        matches!(opened, Err(EvidenceError::Missing { .. })),
        "{opened:?}"
    );
}

#[test]
fn other_kinds_of_builds() {
    let workspace = Workspace::new("kinds");
    let source = source("panicking.rs");
    let built = workspace.compile("dynamic", &source, &["-Copt-level=2", "-Cprefer-dynamic"]);
    let answers = built.panics();
    require_no_wrong_pass(&built, &answers);
    assert_eq!(answers["explicit_not"].answer, PanicAnswer::Absent);

    // this strategy has no start of a panic, only an instruction that stops the program
    let flags = ["-Cpanic=immediate-abort", "-Copt-level=2"];
    let (output, _) = workspace.run("immediate", &source, &flags);
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{text}");
    assert!(text.contains("nightly compiler"), "{text}");
}

/// Ordinary functions in a release build, with each answer that is no pass
#[test]
fn everyday_functions() {
    /// Some call panics
    const FINDINGS: [&str; 6] = [
        "count_up",
        "exchange",
        "header_by_index",
        "limited",
        "share",
        "shorten",
    ];
    /// No call panics, but the machine code still has the check
    ///
    /// The first one relies on a rule about its field. The others end in checks of the standard
    /// library for a wrong order of the elements, a size over the address space or a failed `fmt`
    const FALSE_ALARMS: [&str; 4] = [
        "remember_by_index",
        "sort_and_keep_order",
        "sort_in_place",
        "label",
    ];
    const UNKNOWN: [&str; 3] = ["add_shared", "direction", "show"];

    let workspace = Workspace::new("everyday");
    let source = source("everyday.rs");
    let flags = ["-Copt-level=3", "-Ccodegen-units=16"];
    let built = workspace.compile("everyday", &source, &flags);
    let answers = built.panics();
    assert_eq!(answers.len(), 46);
    assert_eq!(require_no_wrong_pass(&built, &answers), FINDINGS.len());
    for (name, EntryPanic { answer, .. }) in &answers {
        let name = name.as_str();
        let is_expected = match answer {
            PanicAnswer::Conditional { .. } => {
                panic!("unexpected conditional result for plain no_panic")
            }
            PanicAnswer::Absent => ![&FINDINGS[..], &FALSE_ALARMS, &UNKNOWN]
                .concat()
                .contains(&name),
            PanicAnswer::Possible { .. } if panics_of(&built, name).is_empty() => {
                FALSE_ALARMS.contains(&name)
            }
            PanicAnswer::Possible { .. } => FINDINGS.contains(&name),
            PanicAnswer::Unknown(_) => UNKNOWN.contains(&name),
        };
        assert!(is_expected, "{name}: {answer:?}");
    }
}

/// Allocation can call a hook even without a relocation for it in the executable
#[test]
fn allocator_hooks() {
    const TEXT: &str = r#"
        unsafe extern "C" { fn malloc(size: usize) -> *mut u8; }
        #[entry] #[inline(never)] fn allocate(size: usize) -> *mut u8 {
            unsafe { malloc(size) }
        }
        #[entry] #[inline(never)] fn sine(x: f32) -> f32 { x.sin() }
        fn main() {}
    "#;
    const IMPORT: &str = r#"
        std::arch::global_asm!(".symver hook, __free_hook@GLIBC_2.2.5");
        unsafe extern "C" { static hook: usize; }
        #[unsafe(no_mangle)] pub fn address() -> *const usize { &raw const hook }
    "#;
    let workspace = Workspace::new("hooks");
    let normal = program(&workspace, "normal", TEXT, &["-O"]).panics();
    assert_eq!(normal["allocate"].answer, PanicAnswer::Absent);
    for name in [
        "__malloc_hook",
        "__free_hook",
        "__realloc_hook",
        "__memalign_hook",
        "__malloc_initialize_hook",
        "__morecore",
        "__after_morecore_hook",
    ] {
        let imported = name == "__free_hook";
        let definition = if imported {
            IMPORT.to_owned()
        } else {
            format!("#[unsafe(no_mangle)] pub static mut {name}: usize = 0;")
        };
        let flags = ["-O", "-Clink-arg=-rdynamic", "-Cstrip=symbols"];
        let built = program(&workspace, name, &format!("{definition}{TEXT}"), &flags);
        let file = object::File::parse(&*built.bytes).unwrap();
        assert!(
            file.dynamic_symbols()
                .any(|symbol| { symbol.name() == Ok(name) && symbol.is_undefined() == imported }),
            "{name}"
        );
        let answers = built.panics();
        assert_eq!(answers["sine"].answer, PanicAnswer::Absent);
        let answer = &answers["allocate"].answer;
        assert!(
            matches!(answer, PanicAnswer::Unknown(gap) if gap.reason == GapReason::Import("malloc".into())),
            "{name}: {answer:?}"
        );
    }
}

/// An old libm can call the program's own errno accessor from sinf
#[test]
fn indirect_function_in_the_program() {
    const TEXT: &str = r#"
        std::arch::global_asm!(
            ".globl __errno_location",
            ".type __errno_location, @gnu_indirect_function",
            "__errno_location:",
            "lea rax, [rip + replacement]",
            "ret",
        );
        #[unsafe(no_mangle)] extern "C" fn replacement() -> *mut i32 { panic!("replacement") }
        unsafe extern "C" { safe fn __errno_location() -> *mut i32; }
        #[entry] #[inline(never)] fn direct() -> *mut i32 { __errno_location() }
        #[entry] #[inline(never)] fn sine(x: f32) -> f32 { x.sin() }
        fn main() {}
    "#;
    let workspace = Workspace::new("ifunc");
    let built = program(
        &workspace,
        "indirect",
        TEXT,
        &["-O", "-Clink-arg=-rdynamic"],
    );
    let file = object::File::parse(&*built.bytes).unwrap();
    assert!(file.dynamic_symbols().any(|symbol| {
        symbol.name() == Ok("__errno_location")
            && !symbol.is_undefined()
            && matches!(symbol.flags(), SymbolFlags::Elf { st_info, .. }
                if st_info.st_type() == elf::STT_GNU_IFUNC)
    }));
    let answers = built.panics();
    assert!(
        matches!(answers["direct"].answer, PanicAnswer::Unknown(_)),
        "{:?}",
        answers["direct"].answer
    );
    let answer = &answers["sine"].answer;
    assert!(
        matches!(answer, PanicAnswer::Unknown(gap) if gap.reason == GapReason::Import("sinf".into())),
        "{answer:?}"
    );
}

#[test]
fn an_unfinished_call_at_the_end_of_a_function() {
    let mut text = String::from(
        r#"
use std::{arch::asm, hint::black_box};
#[repr(align(64))] struct Wide([u64; 8]);
#[inline(never)] fn leave(code: u64) -> ! {
    unsafe { asm!("syscall", in("rax") 231u64, in("rdi") code, options(noreturn)) }
}
"#,
    );
    let mut mains = String::new();
    for index in 0..16 {
        let body = (0..index)
            .map(|k| format!("n = (n ^ {}).rotate_left({});", 3 + k * 7, k + 1))
            .collect::<String>();
        text += &format!(
            r#"
#[entry] #[inline(never)] fn guarded_{index:02}(mut n: u64) -> u64 {{
    if n == 3 {{ leave(n) }}
    {body}
    n
}}
#[entry] #[inline(never)] fn guarded_{index:02}_unrelated(n: u64) -> u64 {{
    let wide = black_box(Wide([n; 8]));
    if wide.0[3] == 7 {{ panic!("unrelated {index}") }}
    n ^ {index}
}}
"#
        );
        mains += &format!(
            "black_box(guarded_{index:02}(black_box(1))); black_box(guarded_{index:02}_unrelated(black_box(1)));"
        );
    }
    text += &format!("fn main() {{ {mains} }}");
    let workspace = Workspace::new("guarded");
    // in both layouts the call in guarded_15 ends where a function that can panic starts
    for (name, flags) in [
        ("realigned_size", &["-Copt-level=s"][..]),
        (
            "realigned_bfd",
            &["-Copt-level=2", "-Clink-arg=-fuse-ld=bfd"],
        ),
        ("stripped", &["-Copt-level=s", "-Cstrip=symbols"]),
    ] {
        let built = program(&workspace, name, &text, flags);
        let answers = built.panics();
        for index in (0..16).rev() {
            let guarded = format!("guarded_{index:02}");
            let answer = &answers[&guarded].answer;
            assert!(
                matches!(answer, PanicAnswer::Unknown(gap)
                    if gap.reason == GapReason::Instruction("syscall".into())
                        && gap.path.len() == 2
                        && (name == "stripped" || gap.path[1] == "app::leave")),
                "{name} {guarded}: {answer:?}"
            );
            let other = &answers[&format!("{guarded}_unrelated")].answer;
            assert!(
                matches!(other, PanicAnswer::Possible { total: 1, .. }),
                "{other:?}"
            );
        }
    }
}

#[test]
fn an_unfinished_call_in_a_realigned_frame() {
    const TEXT: &str = r#"
use std::{arch::asm, hint::black_box};
#[repr(align(64))] struct Wide([u64; 8]);
#[inline(never)] fn raw(n: u64) -> u64 {
    unsafe { asm!("syscall", inout("rax") 39u64 => _, out("rcx") _, out("r11") _) };
    n
}
#[inline(never)] fn plain(n: u64) -> u64 { black_box(n) }
#[inline(never)] fn sometimes(n: u64) -> u64 {
    if n == 3 { return raw(n) ^ 1 }
    n
}
#[entry] #[inline(never)] fn mixed_frame(n: u64) -> u64 {
    let wide = black_box(Wide([n; 8]));
    sometimes(n) + black_box(&wide).0[3]
}
#[entry] #[inline(never)] fn aligned(n: u64) -> u64 {
    let wide = black_box(Wide([n; 8]));
    let a = raw(n);
    if a == 5 { panic!("after raw") }
    a + black_box(&wide).0[3]
}
#[entry] #[inline(never)] fn aligned_plain(n: u64) -> u64 {
    let wide = black_box(Wide([n; 8]));
    plain(n) + black_box(&wide).0[3]
}
fn main() { black_box([aligned as fn(u64) -> u64, aligned_plain, mixed_frame]); }
"#;
    let workspace = Workspace::new("frames");
    for (name, strip) in [("named", "-Cstrip=none"), ("stripped", "-Cstrip=symbols")] {
        let built = program(&workspace, name, TEXT, &["-Copt-level=2", strip]);
        let answers = built.panics();
        assert_eq!(answers["aligned_plain"].answer, PanicAnswer::Absent);
        // sometimes also has an observed return. The first gap is still inside raw
        let mixed = &answers["mixed_frame"].answer;
        assert!(
            matches!(mixed, PanicAnswer::Unknown(gap)
                if gap.reason == GapReason::Instruction("syscall".into()) && gap.path.len() == 3),
            "{strip}: {mixed:?}"
        );
        let answer = &answers["aligned"].answer;
        require_line(answer, TEXT, "after raw");
        assert!(
            matches!(answer, PanicAnswer::Possible { total: 1, gap: Some(gap), .. }
                if gap.reason == GapReason::Instruction("syscall".into()) && gap.path.len() == 2),
            "{strip}: {answer:?}"
        );
        if strip == "-Cstrip=symbols" {
            // without a frame the search ends at raw, but the gap still rules out a pass
            let frames = section(&built.bytes, ".eh_frame");
            let without = forge(&built, |bytes| bytes[frames].fill(0));
            let answers = without.panics();
            let answer = &answers["aligned"].answer;
            assert!(
                matches!(answer, PanicAnswer::Unknown(gap)
                    if gap.reason == GapReason::Instruction("syscall".into())),
                "{answer:?}"
            );
            assert_eq!(answers["aligned_plain"].answer, PanicAnswer::Absent);
        }
    }
}

#[test]
fn tail_calls_after_a_gap() {
    const TEXT: &str = r#"
use std::{arch::asm, hint::black_box};
#[inline(never)] fn raw(n: u64) -> u64 {
    unsafe { asm!("syscall", inout("rax") 39u64 => _, out("rcx") _, out("r11") _) };
    n
}
#[inline(never)] fn check(n: u64) -> u64 { if n == 7 { panic!("in check") } black_box(n) }
#[entry] #[inline(never)] fn call_after_syscall(n: u64) -> u64 { check(raw(n)) ^ 1 }
#[entry] #[inline(never)] fn tail_after_syscall(n: u64) -> u64 { check(raw(n)) }
#[entry] #[inline(never)] fn tail_after_pointer(f: fn(), n: u64) -> u64 { f(); check(n) }
fn main() { black_box((call_after_syscall(1), tail_after_syscall(1), tail_after_pointer(|| {}, 1))); }
"#;
    let workspace = Workspace::new("tail");
    for (name, strip) in [
        ("tail", "-Cstrip=none"),
        ("tail-stripped", "-Cstrip=symbols"),
    ] {
        let built = program(&workspace, name, TEXT, &["-Copt-level=2", strip]);
        let answers = built.panics();
        for (entry, reason) in [
            (
                "call_after_syscall",
                GapReason::Instruction("syscall".into()),
            ),
            (
                "tail_after_syscall",
                GapReason::Instruction("syscall".into()),
            ),
            ("tail_after_pointer", GapReason::IndirectCall),
        ] {
            let answer = &answers[entry].answer;
            assert!(
                matches!(answer, PanicAnswer::Possible { total: 1, gap: Some(gap), .. }
                if gap.reason == reason),
                "{name} {entry}: {answer:?}"
            );
            require_line(answer, TEXT, "in check");
        }
    }
}

#[test]
fn places_without_unwind_tables() {
    const TEXT: &str = r#"
use std::{arch::asm, hint::black_box};
#[inline(never)] fn raw(n: u64) -> u64 {
    unsafe { asm!("syscall", inout("rax") 39u64 => _, out("rcx") _, out("r11") _) };
    n
}
#[entry] #[unsafe(no_mangle)] #[inline(never)] fn two(n: u64) -> u64 {
    if n == 7 { panic!("one") }
    let d = 100 / black_box(n);
    raw(n) ^ d
}
#[entry] #[inline(never)] fn outer(n: u64) -> u64 {
    let a = two(n);
    if a == 9 { panic!("three") }
    a ^ 2
}
fn main() { black_box(outer(1)); }
"#;
    let workspace = Workspace::new("no-tables");
    let flags = ["-Copt-level=2", "-Cpanic=abort", "-Cforce-unwind-tables=no"];
    let built = program(&workspace, "no-tables", TEXT, &flags);
    // even if only outer has a known size, the call of two is not itself a panic
    let file = object::File::parse(&*built.bytes).unwrap();
    let two = file.symbol_by_name("two").unwrap();
    let size = section(&built.bytes, ".symtab").start + 24 * two.index().0 + 16;
    let unsized_two = forge(&built, |bytes| bytes[size..size + 8].fill(0));
    for program in [&built, &unsized_two] {
        let answers = program.panics();
        for (name, expected) in [("outer", 3), ("two", 2)] {
            let answer = &answers[name].answer;
            assert!(
                matches!(answer, PanicAnswer::Possible { sites, total, gap: Some(gap) }
                if *total == expected && sites.len() == expected && gap.reason == GapReason::Instruction("syscall".into())),
                "{name}: {answer:?}"
            );
            for line in ["one", "100 /", "three"].into_iter().take(expected) {
                require_line(answer, TEXT, line);
            }
        }
    }
}
