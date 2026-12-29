//! Compares the stack bounds of finished executables with what the programs do
//!
//! Each program runs its functions one instruction at a time and reports the deepest use and every
//! executed address. A bound below that use fails the test, and so does an executed address that
//! the reader did not follow. The measurement sees the stack pointer and writes, but no reads

// without the driver there is nothing to build the programs with
#![cfg(feature = "rustc-driver")]

use std::{
    collections::BTreeMap,
    fs,
    ops::Range,
    process::Command,
    sync::atomic::{AtomicU64, AtomicUsize, Ordering},
    thread,
};

use bloodlust_checker::machine::{
    Artifact, EvidenceError, FileDigest, GapReason, Judgment, MACHINE_REQUEST_ENV, StackBound,
    UnitRecord,
};
use object::{Object, ObjectSection};

use crate::harness::{Built, Workspace, clean, mark, source, toolchain};

#[path = "machine/harness.rs"]
mod harness;
#[path = "machine/panics.rs"]
mod panics;
#[path = "machine/programs.rs"]
mod programs;

/// Expected answer about one control in an optimized program
enum Expected {
    /// Bound that some input reaches
    Exact(u64),
    /// Bound of a path that no input takes to its end, next to the measured use
    Above(u64, u64),
    Unknown(GapReason),
}

use Expected::{Above, Exact, Unknown};

fn import(name: &str) -> Expected {
    Unknown(GapReason::Import(name.to_owned()))
}

fn instruction(name: &str) -> Expected {
    Unknown(GapReason::Instruction(name.to_owned()))
}

/// Builds the controls and requires the expected answer about each
fn judge(file: &str, controls: Vec<(&str, Expected)>, flags: &[&[&str]]) {
    let workspace = Workspace::new(file);
    let source = source(&format!("{file}.rs"));

    let built = workspace.compile("optimized", &source, &["-Copt-level=2"]);
    let compared = built.compare();
    let stacks = built.stacks();
    assert_eq!(stacks.len(), controls.len());
    for (name, expected) in &controls {
        let stack = &stacks[*name].stack;
        match expected {
            Exact(bytes) | Above(bytes, _) => {
                let used = if let Above(_, used) = expected {
                    used
                } else {
                    bytes
                };
                assert_eq!(
                    compared.get(*name),
                    Some(&(*bytes, *used)),
                    "{name}: {stack:?}"
                );
                assert_eq!(stack.judge(*bytes), Judgment::Pass, "{name}");
                if let Some(less) = bytes.checked_sub(1) {
                    assert_eq!(stack.judge(less), Judgment::Exceeded, "{name}");
                }
            }
            Unknown(reason) => {
                let StackBound::Unknown(gap) = stack else {
                    panic!("{name}: {stack:?}");
                };
                assert_eq!(&gap.reason, reason, "{name}: {gap}");
                assert_eq!(stack.judge(u64::MAX), Judgment::Unknown, "{name}");
            }
        }
    }
    thread::scope(|scope| {
        for (index, flags) in flags.iter().enumerate() {
            let (workspace, source) = (&workspace, &source);
            scope.spawn(move || {
                workspace
                    .compile(&format!("other-{index}"), source, flags)
                    .compare()
            });
        }
    });
}

#[test]
fn ordinary_functions() {
    judge(
        "controls",
        vec![
            ("tail", Exact(80)),
            ("leaf", Exact(80)),
            ("nested", Exact(144)),
            ("aligned", Exact(1016)),
            ("probed", Exact(10408)),
            ("probed_in_a_loop", Exact(104_008)),
            ("filled", import("memset")),
            ("recursive", Unknown(GapReason::Recursion)),
            ("even", Unknown(GapReason::Recursion)),
            ("odd", Unknown(GapReason::Recursion)),
            ("one_of_three", Exact(160)),
            ("replaced_target", Unknown(GapReason::IndirectCall)),
            // the compiler finds both targets
            ("dynamic", Exact(176)),
            ("selected", Above(1032, 1016)),
            ("panics", Unknown(GapReason::IndirectCall)),
            ("library", import("getpagesize")),
        ],
        &[
            &["-Copt-level=0"],
            &["-Copt-level=1"],
            &["-Copt-level=3", "-Clto=fat"],
            &["-Copt-level=s"],
        ],
    );
}

#[test]
fn unusual_machine_code() {
    judge(
        "assembly",
        vec![
            ("call_16", Exact(16)),
            ("call_64", Exact(64)),
            ("call_256", Exact(256)),
            ("call_1024", Exact(1024)),
            ("call_4096", Exact(4096)),
            ("call_fixed_frame", Exact(4088)),
            ("call_variable_frame", Unknown(GapReason::StackPointer)),
            ("call_switched", Unknown(GapReason::StackPointer)),
            ("call_fixed_loop", Exact(80)),
            ("call_variable_loop", Unknown(GapReason::Limit)),
            ("call_upward", Exact(400)),
            ("call_downward", instruction("std")),
            ("call_overflowing", Unknown(GapReason::ReturnAddress)),
            ("call_returns_elsewhere", Unknown(GapReason::ReturnAddress)),
            ("call_system_call", instruction("syscall")),
            ("call_limited", Exact(16 + 1024)),
            ("call_changed_index", Exact(16 + 4096)),
            ("call_half_index", Unknown(GapReason::IndirectCall)),
            ("call_signed_index", Unknown(GapReason::IndirectCall)),
            ("call_other_flags", Unknown(GapReason::IndirectCall)),
            ("call_trusting", Exact(88)),
            ("call_betrayed", Unknown(GapReason::StackPointer)),
            ("call_spilled", Exact(40)),
            ("call_partly_changed", Unknown(GapReason::StackPointer)),
            ("call_passes_address", Exact(248)),
            ("call_keeps_most_bytes", Above(128, 100)),
            ("call_keeps_address", Above(128, 100)),
            ("call_keeps_high_half", Unknown(GapReason::IndirectCall)),
            ("call_joined_sets", Exact(16 + 1024)),
            ("call_joined_copies", Exact(16 + 16)),
            ("call_joined_unknown", Unknown(GapReason::IndirectCall)),
            ("call_leaves", Exact(320)),
            // the measurement cannot see a read
            ("call_leaves_low", Above(128, 120)),
            ("call_leaves_half", instruction("leave")),
            ("call_returns_half", instruction("ret")),
            ("call_jumps_half", instruction("jmp")),
            ("call_traps", instruction("int3")),
            ("call_stops", Exact(0)),
            ("call_address_and_number", Exact(16 + 1024)),
            ("call_loaded_address", Exact(16 + 1024)),
            ("call_two_addresses", Exact(0)),
            ("call_distance", Exact(256)),
            ("call_address_bits", Unknown(GapReason::StackPointer)),
            ("call_ignores_segment", Exact(100)),
            ("call_selects_bit", Above(128, 88)),
            ("call_wraps_around", Exact(16 + 64)),
            ("call_highest_bit", Exact(512)),
            ("call_address_as_index", Above(128, 100)),
            ("call_known_address_as_index", Above(128, 0)),
            ("call_address_part_in_file", Above(16 + 64, 16 + 16)),
            ("call_address_part_in_static", Above(128, 0)),
            ("call_address_part_in_filled", Above(128, 0)),
            ("call_thread_relative", Above(128, 100)),
            ("call_thread_relative_index", Above(128, 100)),
            ("call_address_by_parts", Above(128, 100)),
            ("call_address_selects_bit", Above(128, 100)),
            ("call_address_part_behind_file", Above(128, 0)),
        ],
        // the second file is loaded where the linker laid it out
        &[&["-Copt-level=0"], &["-Crelocation-model=static"]],
    );
}

/// Ways to compile the generated programs
const FLAGS: [&[&str]; 8] = [
    &["-Copt-level=1"],
    &["-Copt-level=2", "-Ccodegen-units=1"],
    &[
        "-Copt-level=2",
        "-Cforce-frame-pointers=yes",
        "-Cno-redzone",
    ],
    &["-Copt-level=3", "-Clto=fat", "-Cpanic=abort"],
    &["-Copt-level=3", "-Ctarget-cpu=x86-64-v3"],
    &["-Copt-level=3", "-Crelocation-model=static"],
    &["-Copt-level=2", "-Ctarget-feature=+crt-static"],
    &["-Copt-level=s", "-Coverflow-checks=on"],
];

const SEEDS: u64 = 4;

#[test]
fn generated_functions() {
    let workspace = Workspace::new("generated");
    let next = AtomicU64::new(0);
    let bounded = FLAGS.map(|_| AtomicUsize::new(0));
    let joined = AtomicUsize::new(0);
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
                    fs::write(&path, programs::program(seed, number)).unwrap();
                    let built = workspace.compile(&name, &path, FLAGS[kind]);
                    let (joins, functions) = built
                        .compare()
                        .into_keys()
                        .partition::<Vec<_>, _>(|name| name.starts_with('j'));
                    bounded[kind].fetch_add(functions.len(), Ordering::Relaxed);
                    joined.fetch_add(joins.len(), Ordering::Relaxed);
                }
            });
        }
    });
    // a reader that knows nothing would also have no wrong bound
    let bounded = bounded.map(AtomicUsize::into_inner);
    println!(
        "bounds per kind of build: {bounded:?} of {}",
        programs::FUNCTIONS * SEEDS as usize
    );
    assert!(bounded[..6].iter().all(|&count| count >= 80), "{bounded:?}");
    let joined = joined.into_inner();
    let joins = programs::JOINS * FLAGS.len() * SEEDS as usize;
    println!("bounds of joined numbers: {joined} of {joins}");
    assert!(joined >= joins / 2, "{joined} of {joins}");
}

/// Builds the two crates with Cargo in a directory, whose path is an input that Cargo adds
fn cargo(name: &str, profile: &str, flags: &str) -> (Workspace, Built) {
    let workspace = Workspace::new(name);
    for file in [
        "Cargo.toml",
        "src/main.rs",
        "engine/Cargo.toml",
        "engine/src/lib.rs",
    ] {
        let path = workspace.path(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        mark(&source("workspace").join(file), &path);
    }
    let units = [("app", "bin", ""), ("engine", "lib", "engine")];
    let (path, request) = workspace.request("cargo", &units);
    let output = clean(&mut Command::new(toolchain().join("bin/cargo")))
        .args(["build", "--quiet", "--offline", "--profile", profile])
        .args(["--target", "x86_64-unknown-linux-gnu"])
        .env(MACHINE_REQUEST_ENV, path)
        .env("RUSTC", toolchain().join("bin/rustc"))
        .env("RUSTC_WRAPPER", harness::DRIVER)
        .env("RUSTFLAGS", flags)
        // a configuration of the user could select another linker
        .env("CARGO_HOME", workspace.path("cargo-home"))
        .current_dir(workspace.path(""))
        .output()
        .unwrap();
    assert!(output.status.success(), "{profile} {flags} {output:?}");
    let directory = if profile == "dev" { "debug" } else { profile };
    let program = workspace
        .path("target/x86_64-unknown-linux-gnu")
        .join(directory)
        .join("app");

    let built = Built {
        bytes: fs::read(&program).unwrap(),
        records: request.read_records().unwrap(),
        program,
    };

    (workspace, built)
}

#[test]
fn profiles_and_linkers() {
    // the bounds of `leaf` and of `mix`, which calls it
    let release = (72, 136);
    let builds = [
        ("dev", "", (232, 344)),
        ("release", "", release),
        ("release", "-Clink-arg=-fuse-ld=bfd", release),
        ("release", "-Clink-arg=-Wl,--icf=all", release),
        ("release", "-Ctarget-feature=+crt-static", release),
        ("fat", "", release),
        ("thin", "", release),
        ("many", "", release),
        ("abort", "", release),
        ("strip", "", release),
        ("size", "", (128, 192)),
        ("checks", "", release),
    ];
    thread::scope(|scope| {
        for (profile, flags, (leaf, mix)) in builds {
            scope.spawn(move || {
                let (_workspace, built) = cargo("profiles", profile, flags);
                let output = clean(&mut Command::new(&built.program)).output().unwrap();
                assert_eq!(output.stdout, b"24 2\n", "{profile} {flags}");

                let bounds = built
                    .stacks()
                    .into_iter()
                    .map(|(name, stack)| match stack.stack {
                        StackBound::Within { bytes, path } => (name, (bytes, path.len())),
                        StackBound::Unknown(gap) => panic!("{profile} {flags} {name}: {gap}"),
                    })
                    .collect::<BTreeMap<_, _>>();
                assert_eq!(bounds.len(), 5, "{profile} {flags}");
                assert_eq!(bounds["leaf"], (leaf, 1), "{profile} {flags}");
                assert_eq!(
                    bounds["private::{impl#0 private::Mixer}::mix"],
                    (mix, 2),
                    "{profile} {flags}"
                );
                assert!(
                    bounds.contains_key("{impl#0 Unused}::never"),
                    "{profile} {flags}"
                );
            });
        }
    });
}

/// Returns the position of a section in the file
fn section(bytes: &[u8], name: &str) -> Range<usize> {
    let file = object::File::parse(bytes).unwrap();
    let (start, size) = file.section_by_name(name).unwrap().file_range().unwrap();

    start as usize..(start + size) as usize
}

/// Changes the file and records the new hash, as if the build had made it this way
fn forge(built: &Built, change: impl FnOnce(&mut Vec<u8>)) -> Built {
    let mut bytes = built.bytes.clone();
    change(&mut bytes);
    assert_ne!(bytes, built.bytes, "the change does nothing");
    let mut records = built.records.clone();
    for record in &mut records {
        record.executable = record.executable.map(|_| FileDigest::of(&bytes));
    }

    Built {
        program: built.program.clone(),
        bytes,
        records,
    }
}

#[test]
fn records_and_executables_of_different_builds() {
    let (_workspace, built) = cargo("evidence", "release", "");
    let (_other_workspace, other) = cargo("evidence", "release", "-Ctarget-cpu=x86-64-v2");
    let open = |bytes: &[u8], records: &[UnitRecord]| Artifact::open(bytes, records).map(|_| ());
    let [app, engine] = built.records.as_slice() else {
        panic!("{:?}", built.records);
    };
    let recorded = app.executable.unwrap();
    assert_eq!(open(&built.bytes, &built.records), Ok(()));

    let mut changed = built.bytes.clone();
    *changed.last_mut().unwrap() ^= 1;
    let found = FileDigest::of(&changed);
    assert_eq!(
        open(&changed, &built.records),
        Err(EvidenceError::Changed { recorded, found })
    );
    let found = FileDigest::of(&other.bytes);
    assert_eq!(
        open(&other.bytes, &built.records),
        Err(EvidenceError::Changed { recorded, found })
    );

    // the table in the file shows which build of a crate was linked
    let package = engine.build.package.clone();
    assert_eq!(
        open(&built.bytes, &[app.clone(), other.records[1].clone()]),
        Err(EvidenceError::Missing { package })
    );
    assert_eq!(
        open(&built.bytes, std::slice::from_ref(app)),
        Err(EvidenceError::Unrecorded(engine.build.digest()))
    );
    let mut flags = engine.clone();
    flags.build.inputs.overflow_checks ^= true;
    let package = engine.build.package.clone();
    assert_eq!(
        open(&built.bytes, &[app.clone(), flags]),
        Err(EvidenceError::Missing { package })
    );
    let mut fewer = engine.clone();
    fewer.build.contracts.pop();
    let package = engine.build.package.clone();
    assert_eq!(
        open(&built.bytes, &[app.clone(), fewer]),
        Err(EvidenceError::Missing { package })
    );
    assert_eq!(
        open(&built.bytes, std::slice::from_ref(engine)),
        Err(EvidenceError::Executables(0))
    );
    assert_eq!(
        open(&built.bytes, &[app.clone(), app.clone()]),
        Err(EvidenceError::Executables(2))
    );
    // only the order of the names is different, which would give each function another name
    let mut swapped = engine.clone();
    swapped.build.contracts.swap(0, 1);
    let package = engine.build.package.clone();
    assert_eq!(
        open(&built.bytes, &[app.clone(), swapped]),
        Err(EvidenceError::Missing { package })
    );
    let mut raised = engine.clone();
    raised.build.contracts[0].contract.stack = Some(1 << 20);
    let package = engine.build.package.clone();
    assert_eq!(
        open(&built.bytes, &[app.clone(), raised]),
        Err(EvidenceError::Missing { package })
    );
    // a record cannot say that its library is not in the file while the table is there
    let mut elsewhere = engine.clone();
    elsewhere.build.library = Some("0000000000000000".to_owned());
    let digest = engine.build.digest();
    assert_eq!(
        open(&built.bytes, &[app.clone(), elsewhere]),
        Err(EvidenceError::Unrecorded(digest))
    );
    let mut renamed = engine.clone();
    renamed.build.package = app.build.package.clone();
    let package = app.build.package.clone();
    assert_eq!(
        open(&built.bytes, &[app.clone(), renamed]),
        Err(EvidenceError::Missing { package })
    );
    let mut target = engine.clone();
    target.build.target = app.build.target.clone();
    let package = engine.build.package.clone();
    assert_eq!(
        open(&built.bytes, &[app.clone(), target]),
        Err(EvidenceError::Missing { package })
    );
    let mut compiler = engine.clone();
    compiler.build.inputs.compiler = "0123456789abcdef0123456789abcdef01234567".parse().unwrap();
    assert_eq!(
        open(&built.bytes, &[app.clone(), compiler]),
        Err(EvidenceError::Compilers)
    );
}

#[test]
fn damaged_sections() {
    let (_workspace, built) = cargo("damaged", "release", "");
    let bound = |built: &Built, name: &str| built.stacks().remove(name).unwrap().stack;
    let leaf = built.stacks().remove("leaf").unwrap();
    let start = *leaf.code.first().unwrap();

    // the size follows the address, and 72 bytes are more than the record that LLVM made
    let sizes = section(&built.bytes, ".stack_sizes");
    let position = built.bytes[sizes.clone()]
        .windows(8)
        .position(|bytes| bytes == start.to_le_bytes())
        .unwrap();
    let record = sizes.start + position + 8;
    assert_eq!(built.bytes[record], 0, "the red zone is not in the record");
    let larger = forge(&built, |bytes| bytes[record] = 127);
    let StackBound::Unknown(gap) = bound(&larger, "private::{impl#0 private::Mixer}::mix") else {
        panic!("a record that contradicts the code was ignored");
    };
    let bytes = 72;
    assert_eq!(gap.reason, GapReason::Record { record: 127, bytes });
    assert_eq!(gap.address, start);
    assert_eq!(gap.path, ["<app::private::Mixer>::mix", "engine::leaf"]);

    // without any record the code still proves the same bound
    let absent = forge(&built, |bytes| {
        let names = section(bytes, ".shstrtab");
        let name = bytes[names.clone()]
            .windows(12)
            .position(|bytes| bytes == b".stack_sizes")
            .unwrap();
        bytes[names.start + name + 1] = b'X';
    });
    assert_eq!(bound(&absent, "leaf"), leaf.stack);

    let table = section(&built.bytes, "bloodlust_entries").start;
    for (offset, what) in [(0, "magic number"), (40, "count")] {
        let damaged = forge(&built, |bytes| bytes[table + offset] ^= 0x7f);
        let opened = Artifact::open(&damaged.bytes, &damaged.records);
        assert!(
            matches!(opened, Err(EvidenceError::Table(_))),
            "{what}: {opened:?}"
        );
    }
    let truncated = forge(&built, |bytes| bytes.truncate(100));
    let opened = Artifact::open(&truncated.bytes, &truncated.records);
    assert!(matches!(opened, Err(EvidenceError::Image(_))), "{opened:?}");
}

#[test]
fn records_of_jump_tables() {
    let workspace = Workspace::new("jump-tables");
    let path = workspace.path("app.rs");
    let arms = |first: u32| {
        (0..8)
            .map(|arm| format!("{arm} => call::<{}>(),", first + arm))
            .collect::<String>()
    };
    let text = format!(
        "#[inline(never)] fn call<const N: u32>() {{ std::hint::black_box(N); }}
        #[entry] fn one(n: u32) {{ match n {{ {} _ => {{}} }} }}
        #[entry] fn two(n: u32) {{ match n {{ {} _ => {{}} }} }}
        fn main() {{ let n = std::hint::black_box(3); one(n); two(n); }}",
        arms(0),
        arms(8)
    );
    fs::write(&path, text).unwrap();
    let built = workspace.compile("tables", &path, &["-Copt-level=2"]);
    let tables = section(&built.bytes, ".llvm_jump_table_sizes");
    assert!(tables.len() >= 32, "one record: {tables:?}");
    let open = |address: u64| {
        let forged = forge(&built, |bytes| {
            for (index, count) in [3_u64, 4].into_iter().enumerate() {
                let record = tables.start + 16 * index;
                bytes[record..record + 8].copy_from_slice(&address.to_le_bytes());
                bytes[record + 8..record + 16].copy_from_slice(&count.to_le_bytes());
            }
        });
        Artifact::open(&forged.bytes, &forged.records).map(drop)
    };

    // a linker writes address zero for each table of a function that it removed
    assert_eq!(open(0), Ok(()));
    let contradiction = open(4096);
    assert!(
        matches!(contradiction, Err(EvidenceError::Image(_))),
        "{contradiction:?}"
    );
}

#[test]
fn refused_builds() {
    let workspace = Workspace::new("refused");
    let path = workspace.path("app.rs");
    let text = "
        #[entry] fn known() {}
        fn twice() { { #[entry] fn inner() {} } { #[entry] fn inner() {} } }
        fn main() { known(); twice(); }";
    let cases: [(&str, &[&str], &str); 5] = [
        (
            "#[entry] fn generic<T>(_: T) {}",
            &[],
            "not a generic function",
        ),
        (
            "#[entry] static VALUE: u8 = 0;",
            &[],
            "not item that is not a function",
        ),
        (
            "",
            &["-Cinstrument-coverage"],
            "with `-C instrument-coverage`",
        ),
        ("", &["-Cprofile-generate"], "with `-C profile-generate`"),
        ("", &["-Clinker-plugin-lto"], "with `-C linker-plugin-lto`"),
    ];
    for (index, (item, flags, message)) in cases.into_iter().enumerate() {
        let name = format!("case-{index}");
        fs::write(&path, format!("{text} {item}")).unwrap();
        let (output, request) = workspace.run(&name, &path, flags);
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(!output.status.success(), "{item} {flags:?}");
        assert!(stderr.contains(message), "{item} {flags:?}: {stderr}");
        assert!(request.read_records().is_err(), "{item} {flags:?}");
        assert!(!workspace.path(&name).exists(), "{item} {flags:?}");
    }
    fs::write(&path, text).unwrap();
    let built = workspace.compile("known", &path, &[]);
    let names = built.stacks().into_keys().collect::<Vec<_>>();
    assert_eq!(names, ["known", "{fn twice}::inner", "{fn twice}::inner#1"]);
}

/// The added static must not change what the compiler says about a strict crate
#[test]
fn strict_crates() {
    let workspace = Workspace::new("strict");
    let path = workspace.path("app.rs");
    let text = "//! A crate that refuses every warning
        #![deny(warnings, missing_docs, unused, unreachable_pub, clippy::all)]
        #![forbid(unsafe_code)]
        fn main() {}";
    fs::write(&path, text).unwrap();
    let (output, request) = workspace.run("strict", &path, &[]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stderr, b"");
    // a crate without limits still has a table, which shows that it is in the file
    let records = request.read_records().unwrap();
    let bytes = fs::read(workspace.path("strict")).unwrap();
    assert_eq!(records[0].build.contracts, []);
    assert!(
        Artifact::open(&bytes, &records)
            .unwrap()
            .stacks()
            .is_empty()
    );
}
