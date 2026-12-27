//! Builds consumers that pick single features, alone and next to consumers that pick others
//!
//! A run-time limit must never compile without its guard. The macro crate has no features, so
//! the features of the library and the way to the attribute are everything that can differ

// its consumers choose their own features, whatever this package is tested with
#![cfg(feature = "default")]

use std::{
    collections::BTreeMap,
    env, fs,
    fs::File,
    path::{Path, PathBuf},
    process::Command,
    sync::LazyLock,
};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

const MISSING_BUDGET: &str = "`no_alloc` and `budget(...)` need the `budget` feature of `bloodlust`. Add \"budget\" to its `features` in Cargo.toml. For zero heap requests, `no_alloc(static)` uses only the checker and gives up the run-time guard.";

/// Selection of features with a program that uses each of them
struct Consumer {
    name: &'static str,
    features: &'static [&'static str],
    program: &'static str,
}

const CONSUMERS: &[Consumer] = &[
    Consumer {
        name: "nothing",
        features: &[],
        program: "use bloodlust as _;\nfn main() {}\n",
    },
    Consumer {
        name: "only-contract",
        features: &["contract"],
        // own names win over a glob import, whatever other features add to it
        program: r#"
            use bloodlust::*;
            mod linear { pub fn run() -> u8 { 2 } }
            fn check() -> u8 { 3 }
            #[contract(effects())]
            fn sum() -> u8 { linear::run() + check() }
            #[contract(effects(), no_alloc(static))]
            fn doubled(x: u8) -> u8 { x.wrapping_mul(2) }
            fn main() { assert_eq!(doubled(sum()), 10); }
        "#,
    },
    Consumer {
        name: "only-budget",
        features: &["budget"],
        program: r#"
            use bloodlust::{Counting, Limits, Run, check, prepare_thread};
            #[global_allocator]
            static HEAP: Counting<std::alloc::System> = Counting::new(std::alloc::System);
            fn main() {
                prepare_thread().unwrap();
                let run = check(Limits::NONE, || std::hint::black_box(vec![1_u8])).unwrap();
                assert!(matches!(run, Run::Exceeded { usage, .. } if usage.requests() == 1));
            }
        "#,
    },
    Consumer {
        name: "only-linear",
        features: &["linear"],
        program: r#"
            use bloodlust::linear::{Outcome, Resource, run};
            struct Count(u8);
            impl Resource for Count {
                type Output = u8;
                type Error = ();
                type View<'a> = &'a mut u8;
                fn view(&mut self) -> &mut u8 { &mut self.0 }
                fn finish(self) -> Result<u8, ()> { Ok(self.0) }
                fn abort(self) -> Result<(), ()> { Ok(()) }
            }
            fn main() {
                let outcome = run(Count(1), |mut open| { *open.view() += 1; open.finish() });
                assert_eq!(outcome, Outcome::Finished(Ok(2)));
            }
        "#,
    },
    Consumer {
        name: "only-scratch",
        features: &["scratch"],
        program: r#"
            use bloodlust::{Scratch, ScratchVecExt};
            fn main() {
                let mut storage = [const { std::mem::MaybeUninit::uninit() }; 2];
                let scratch: Scratch<'_> = Scratch::new(&mut storage);
                let mut bytes = Vec::new_in(&scratch);
                bytes.try_reserve_exact(2).unwrap();
                bytes.try_push(1_u8).unwrap();
                bytes.try_push(2).unwrap();
                assert_eq!(bytes.try_push(3).unwrap_err().value, 3);
            }
        "#,
    },
    Consumer {
        name: "only-steps",
        features: &["steps"],
        program: r#"
            use bloodlust::{Steps, StepsExhausted};
            fn main() {
                let mut steps = Steps::new(3);
                let result = steps.lend(2, |part| {
                    part.tick()?;
                    part.tick_n(2)
                });
                assert_eq!(result, Err(StepsExhausted));
                assert_eq!((steps.used(), steps.remaining()), (1, 2));
            }
        "#,
    },
    Consumer {
        name: "limited-scratch",
        features: &["contract", "budget", "scratch"],
        program: r#"
            use bloodlust::{Counting, Scratch, contract, prepare_thread};
            #[global_allocator]
            static HEAP: Counting<std::alloc::System> = Counting::new(std::alloc::System);
            #[contract(effects(), no_alloc)]
            fn fill(scratch: &Scratch<'_>) -> u8 {
                let mut bytes = Vec::with_capacity_in(1, scratch);
                bytes.push(7);
                bytes[0]
            }
            fn main() {
                prepare_thread().unwrap();
                let mut storage = [const { std::mem::MaybeUninit::uninit() }; 1];
                assert_eq!(fill(&Scratch::new(&mut storage)), 7);
            }
        "#,
    },
];

/// Every feature that has a say in the guard of a limit
const GUARDS: [(&str, &[&str]); 4] = [
    ("limits-nothing", &[]),
    ("limits-contract", &["contract"]),
    ("limits-budget", &["budget"]),
    ("limits-both", &["contract", "budget"]),
];

/// Declares two limits through `ATTRIBUTE`, then says whether each call entered its guard
///
/// The thread is not prepared, so an entered guard always panics
const LIMITS: &str = "\
#[ATTRIBUTE(effects(), no_alloc)]
fn zero() {}

#[ATTRIBUTE(effects(), budget(allocations = 1))]
fn one() {}

fn main() {
    for call in [zero, one] {
        match std::panic::catch_unwind(call) {
            Ok(()) => println!(\"unguarded\"),
            Err(_) => println!(\"guarded\"),
        }
    }
}
";

const GUARDED: &str = "guarded\nguarded\n";

/// Generated packages, built in one directory
struct Workspace {
    root: PathBuf,
    /// Keeps a second test run away from the shared build directory
    _lock: File,
}

static WORKSPACE: LazyLock<Workspace> = LazyLock::new(Workspace::generate);

impl Workspace {
    fn generate() -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("features");
        fs::create_dir_all(&root).unwrap();
        let lock = File::create(root.join("lock")).unwrap();
        lock.lock().unwrap();
        let packages = root.join("workspace");
        if packages.exists() {
            fs::remove_dir_all(&packages).unwrap();
        }
        let workspace = Self { root, _lock: lock };

        workspace.write(
            "Cargo.toml",
            "[workspace]\nresolver = \"3\"\nmembers = [\"*\"]\n",
        );
        // reuses the reviewed versions, so that no test needs the network
        let versions = fs::read_to_string(Path::new(ROOT).join("Cargo.lock")).unwrap();
        workspace.write("Cargo.lock", &versions);

        for consumer in CONSUMERS {
            let name = consumer.name;
            workspace.package(name, &dependency(consumer.features));
            workspace.write(&format!("{name}/src/main.rs"), consumer.program);
        }

        let macros = format!("bloodlust-macros = {{ path = '{ROOT}/bloodlust-macros' }}\n");
        for (name, features) in GUARDS {
            workspace.package(name, &(dependency(features) + &macros));
            for (route, attribute) in [
                ("attribute", "bloodlust::contract"),
                ("direct", "bloodlust_macros::contract"),
            ] {
                let program = LIMITS.replace("ATTRIBUTE", attribute);
                workspace.write(&format!("{name}/src/bin/{name}-{route}.rs"), &program);
            }
        }

        // cargo builds the library twice for these, for the build script and for the program
        let program = LIMITS.replace("ATTRIBUTE", "bloodlust::contract");
        let script = program.replace("Ok(()) => println!(\"unguarded\")", "Ok(()) => panic!()");
        for (name, features, script_features) in [
            (
                "split-script",
                &["contract"][..],
                &["contract", "budget"][..],
            ),
            ("split-program", &["contract", "budget"], &["contract"]),
        ] {
            let dependencies = format!(
                "{}[build-dependencies]\n{}",
                dependency(features),
                dependency(script_features)
            );
            workspace.package(name, &dependencies);
            workspace.write(&format!("{name}/src/main.rs"), &program);
            workspace.write(&format!("{name}/build.rs"), &script);
        }

        workspace
    }

    fn package(&self, name: &str, dependencies: &str) {
        let manifest = format!(
            "[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\
             publish = false\n\n[dependencies]\n{dependencies}"
        );
        self.write(&format!("{name}/Cargo.toml"), &manifest);
    }

    fn write(&self, path: &str, contents: &str) {
        let path = self.root.join("workspace").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    /// Runs Cargo on some packages, which then share their features
    fn cargo(&self, arguments: &[&str], packages: &[&str]) -> Output {
        let output = Command::new(env!("CARGO"))
            .current_dir(self.root.join("workspace"))
            .args(arguments)
            .args(packages.iter().flat_map(|name| ["--package", name]))
            .args(["--offline", "--color=never"])
            .env("CARGO_TARGET_DIR", self.root.join("target"))
            .env("CARGO_BUILD_BUILD_DIR", self.root.join("target"))
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .output()
            .unwrap();

        Output {
            succeeded: output.status.success(),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }

    /// Builds packages together, without a warning
    #[track_caller]
    fn build(&self, packages: &[&str]) {
        let build = self.cargo(&["build", "--message-format=short"], packages);
        assert!(build.succeeded, "{packages:?}: {}", build.stderr);
        assert!(!build.stderr.contains("warning"), "{}", build.stderr);
    }

    /// Runs a program of the last build and returns what it printed
    #[track_caller]
    fn run(&self, program: &str) -> String {
        let output = Command::new(self.root.join("target/debug").join(program))
            .output()
            .unwrap();
        assert!(output.status.success(), "{program}: {output:?}");

        String::from_utf8(output.stdout).unwrap()
    }

    /// Returns the located errors of a build that must fail, as file, line and message
    #[track_caller]
    fn errors(&self, package: &str, arguments: &[&str]) -> Vec<(String, usize, String)> {
        let arguments = [&["build", "--message-format=short"], arguments].concat();
        let build = self.cargo(&arguments, &[package]);
        assert!(!build.succeeded, "{package} {arguments:?} was accepted");

        build
            .stderr
            .lines()
            .filter_map(|line| {
                let (location, message) = line.split_once(": error")?;
                let mut location = location.split(':');
                let file = Path::new(location.next()?)
                    .file_name()?
                    .to_str()?
                    .to_owned();
                let line = location.next()?.parse().ok()?;
                let (_, message) = message.split_once(": ")?;
                Some((file, line, message.to_owned()))
            })
            .collect()
    }
}

struct Output {
    succeeded: bool,
    stdout: String,
    stderr: String,
}

fn dependency(features: &[&str]) -> String {
    format!(
        "bloodlust = {{ path = '{ROOT}', default-features = false, features = {features:?} }}\n"
    )
}

/// Errors that a program with [`LIMITS`] gets at its two clauses
fn missing_budget(file: &str) -> Vec<(String, usize, String)> {
    [1, 4]
        .map(|line| (file.to_owned(), line, MISSING_BUDGET.to_owned()))
        .into()
}

#[test]
fn every_selection_works_alone_and_with_all_others() {
    for consumer in CONSUMERS {
        WORKSPACE.build(&[consumer.name]);
        assert_eq!(WORKSPACE.run(consumer.name), "", "{}", consumer.name);
    }

    // one build of the library now has the features of all consumers
    let names: Vec<_> = CONSUMERS.iter().map(|consumer| consumer.name).collect();
    WORKSPACE.build(&names);
    for name in names {
        assert_eq!(WORKSPACE.run(name), "", "{name}");
    }
}

#[test]
fn only_the_attribute_has_dependencies() {
    for consumer in CONSUMERS {
        let tree = WORKSPACE.cargo(
            &[
                "tree",
                "--edges=normal,build",
                "--prefix=none",
                "--format={lib}",
            ],
            &[consumer.name],
        );
        assert!(tree.succeeded, "{}", tree.stderr);
        let libraries: Vec<_> = tree
            .stdout
            .lines()
            .filter(|line| !line.is_empty())
            .collect();

        if consumer.features.contains(&"contract") {
            for name in ["bloodlust", "bloodlust_macros", "syn"] {
                assert!(
                    libraries.contains(&name),
                    "{}: {libraries:?}",
                    consumer.name
                );
            }
        } else {
            assert_eq!(libraries, ["bloodlust"], "{}", consumer.name);
        }
    }
}

#[test]
fn no_limit_is_accepted_without_its_guard() {
    let mut accepted = BTreeMap::new();
    for (name, features) in GUARDS {
        for route in ["attribute", "direct"] {
            let program = format!("{name}-{route}");
            let has_attribute = route == "direct" || features.contains(&"contract");
            if has_attribute && features.contains(&"budget") {
                let bin = format!("--bin={program}");
                let build = WORKSPACE.cargo(&["build", &bin], &[name]);
                assert!(build.succeeded, "{program}: {}", build.stderr);
                accepted.insert(program.clone(), WORKSPACE.run(&program));
                continue;
            }

            let errors = WORKSPACE.errors(name, &["--bin", &program]);
            if features.contains(&"contract") {
                assert_eq!(errors, missing_budget(&format!("{program}.rs")));
            } else {
                // there is no attribute, or the macro crate was named without a library behind it
                assert!(!errors.is_empty(), "{program} failed for another reason");
            }
        }
    }

    let expected = [
        "limits-both-attribute",
        "limits-both-direct",
        "limits-budget-direct",
    ]
    .map(|program| (program.to_owned(), GUARDED.to_owned()));
    assert_eq!(accepted, expected.into());
}

#[test]
fn a_budget_from_another_crate_brings_its_guard() {
    WORKSPACE.build(&["limits-contract", "only-budget"]);
    for route in ["attribute", "direct"] {
        assert_eq!(WORKSPACE.run(&format!("limits-contract-{route}")), GUARDED);
    }
}

#[test]
fn a_build_script_does_not_lend_its_budget_to_the_program() {
    // the script of the first package ran and found its own guards before the program was refused
    assert_eq!(
        WORKSPACE.errors("split-script", &[]),
        missing_budget("main.rs")
    );
    assert_eq!(
        WORKSPACE.errors("split-program", &[]),
        missing_budget("build.rs")
    );
}
