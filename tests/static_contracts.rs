//! Contracts without `runtime` leave the compiled program alone, and old callers hear about it

// the consumer uses the default features, whatever this package is tested with
#![cfg(feature = "default")]

use std::{
    env, fs,
    fs::File,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// The attributes stay in the source of every variant, so that panics keep their lines. Every
/// variant loads the library, because a debug build shares generic code with loaded crates
const CONSUMER: &str = r#"
use std::hint::black_box;

use bloodlust as _;

#[cfg_attr(contracts, bloodlust::contract(effects(), NO_ALLOC, no_copy, no_block, deterministic, no_panic))]
#[unsafe(no_mangle)]
pub fn blend(a: u8, b: u8) -> u8 {
    ((u16::from(a) + u16::from(b)) / 2) as u8
}

#[cfg_attr(contracts, bloodlust::contract(effects(), NO_ALLOC))]
#[unsafe(no_mangle)]
pub fn shade(pixels: &mut [u8], at: usize) -> u8 {
    for pixel in pixels.iter_mut() {
        *pixel = blend(*pixel, 7);
    }
    pixels[at]
}

#[cfg_attr(contracts, bloodlust::contract(effects(), BUDGET))]
#[unsafe(no_mangle)]
pub fn name(id: u32) -> String {
    let mut name = String::with_capacity(16);
    name.push_str(if id == 0 { "none" } else { "some" });
    name
}

#[cfg_attr(contracts, bloodlust::contract(effects(), NO_ALLOC))]
fn twice<T: Copy>(value: T, f: impl Fn(T) -> T) -> T {
    f(f(value))
}

pub struct Frame(pub Vec<u8>);

impl Frame {
    #[cfg_attr(contracts, bloodlust::contract(effects(), NO_ALLOC))]
    pub fn first(&self) -> Option<&u8> {
        self.0.first()
    }
}

#[unsafe(no_mangle)]
pub fn draw(frame: &Frame) -> u32 {
    let first = u32::from(*frame.first().unwrap_or(&0));
    twice(black_box(first), |n| n.wrapping_mul(3))
}
"#;

struct Consumer {
    root: PathBuf,
    /// Keeps a second test run away from the shared build directory
    _lock: File,
}

impl Consumer {
    fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        fs::create_dir_all(root.join("src")).unwrap();
        let lock = File::create(root.join("lock")).unwrap();
        lock.lock().unwrap();
        // reuses the reviewed versions, so that no test needs the network
        fs::copy(Path::new(ROOT).join("Cargo.lock"), root.join("Cargo.lock")).unwrap();
        let manifest = format!(
            "[workspace]\n[package]\nname = \"consumer\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\
             [dependencies]\nbloodlust = {{ path = '{ROOT}' }}\n\
             [lints.rust]\nunexpected_cfgs = {{ level = \"allow\" }}\n"
        );
        fs::write(root.join("Cargo.toml"), manifest).unwrap();

        Self { root, _lock: lock }
    }

    fn cargo(&self, source: &str, args: &[&str]) -> Output {
        fs::write(self.root.join("src/lib.rs"), source).unwrap();
        let output = Command::new(env!("CARGO"))
            .args(["rustc", "--offline", "--lib", "--color=never"])
            .args(args)
            .env("CARGO_TARGET_DIR", self.root.join("target"))
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .current_dir(&self.root)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");

        output
    }

    /// Compiles the consumer alone and returns its assembly
    fn assembly(&self, source: &str, profile: &[&str], flags: &[&str]) -> String {
        let path = self.root.join("consumer.s");
        // the variants are one file under one name, so a fresh time stamp has to separate them
        if path.exists() {
            fs::remove_file(&path).unwrap();
        }
        let emit = format!("--emit=asm={}", path.display());
        let mut args = profile.to_vec();
        args.extend(["--", "-Ccodegen-units=1", emit.as_str()]);
        args.extend(flags);
        self.cargo(source, &args);

        fs::read_to_string(&path).unwrap()
    }
}

#[test]
fn contracts_without_runtime_leave_the_machine_code_identical() {
    let consumer = Consumer::new("static-contracts");
    let spelled = |no_alloc: &str, budget: &str| {
        CONSUMER
            .replace("NO_ALLOC", no_alloc)
            .replace("BUDGET", budget)
    };
    let free = spelled(
        "no_alloc",
        "budget(allocations = 1, copies = 1, stack = 4096)",
    );
    let guarded = spelled(
        "no_alloc(runtime)",
        "budget(allocations = 1, copies = 1, stack = 4096, runtime)",
    );
    for profile in [&["--release"][..], &[]] {
        let plain = consumer.assembly(&free, profile, &[]);
        for function in ["blend:", "shade:", "name:", "draw:"] {
            assert!(plain.contains(function), "{function} is not compiled");
        }
        let checked = consumer.assembly(&free, profile, &["--cfg=contracts"]);
        assert!(plain == checked, "{profile:?}: a contract changed the code");

        // the comparison has to notice a guard
        let guarded = consumer.assembly(&guarded, profile, &["--cfg=contracts"]);
        assert!(plain != guarded, "{profile:?}: a guard left no trace");
        assert!(guarded.contains("enter_budget"), "{profile:?}");
        assert!(!checked.contains("enter_budget"), "{profile:?}");
    }
}

#[test]
fn the_old_setup_call_says_what_changed() {
    let consumer = Consumer::new("old-setup");
    let source = "pub fn start() { bloodlust::prepare_thread().unwrap(); }\n";
    let warning = String::from_utf8(consumer.cargo(source, &[]).stderr).unwrap();
    for part in [
        "use of deprecated function `bloodlust::prepare_thread`",
        "write `no_alloc(runtime)` or `budget(..., runtime)`",
    ] {
        assert!(warning.contains(part), "{part}\n{warning}");
    }
    let renamed = source.replace("prepare_thread", "prepare_counting");
    let quiet = String::from_utf8(consumer.cargo(&renamed, &[]).stderr).unwrap();
    assert!(!quiet.contains("warning"), "{quiet}");
}
