//! Machine, toolchains and source revision behind a run

use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::Duration,
};

use color_eyre::eyre::{OptionExt, Result, WrapErr, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

/// Exact compiler of the checker
#[derive(Debug, Deserialize)]
struct Pin {
    channel: String,
    commit: String,
    host: String,
}

/// One installed toolchain, addressed without rustup so that no proxy is timed
#[derive(Debug, Clone)]
pub struct Toolchain {
    /// Directory with `bin` and `lib`
    pub sysroot: PathBuf,
}

impl Toolchain {
    /// Returns the path of one of its programs
    pub fn program(&self, name: &str) -> PathBuf {
        self.sysroot.join("bin").join(name)
    }

    fn version(&self) -> Result<Value> {
        Ok(json!({
            "rustc": text(Command::new(self.program("rustc")).arg("-Vv"))?,
            "cargo": text(Command::new(self.program("cargo")).arg("-V"))?,
        }))
    }
}

/// Pinned toolchain with its private rustup home
#[derive(Debug, Clone)]
pub struct Pinned {
    /// Toolchain that builds and runs the checker
    pub toolchain: Toolchain,
    /// Value for `BLOODLUST_PIN_HOME`
    pub home: PathBuf,
}

/// Everything that identifies where and what this run measured
pub struct Host {
    /// Root of the repository
    pub repository: PathBuf,
    /// Ordinary user toolchain
    pub stable: Toolchain,
    /// Present when this run measures builds
    pub pinned: Option<Pinned>,
}

impl Host {
    /// Finds the toolchains, and requires the pinned one when `needs_pin` is set
    pub fn inspect(needs_pin: bool) -> Result<Self> {
        let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .ok_or_eyre("the package has no parent directory")?
            .to_owned();
        let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let sysroot = text(Command::new(rustc).args(["--print", "sysroot"]))?;
        let pinned = needs_pin.then(|| find_pin(&repository)).transpose()?;

        Ok(Self {
            repository,
            stable: Toolchain {
                sysroot: sysroot.into(),
            },
            pinned,
        })
    }

    /// Collects the metadata that a result is meaningless without
    pub fn describe(&self) -> Result<Value> {
        let git = |arguments: &[&str]| {
            text(
                Command::new("git")
                    .arg("-C")
                    .arg(&self.repository)
                    .args(arguments),
            )
        };
        let lockfiles = ["", "checker/", "fixtures/", "measure/"]
            .map(|part| self.repository.join(part).join("Cargo.lock"));
        let cpu = Path::new("/sys/devices/system/cpu");

        Ok(json!({
            "started": text(&mut Command::new("date"))?,
            "revision": git(&["rev-parse", "HEAD"])?,
            "uncommitted": git(&["status", "--porcelain"])?,
            "lockfiles_sha256": text(Command::new("sha256sum").args(lockfiles))?,
            "stable": self.stable.version()?,
            "pinned": self.pinned.as_ref().map(|pinned| pinned.toolchain.version()).transpose()?,
            "kernel": text(Command::new("uname").arg("-srvm"))?,
            "cpu": text(&mut Command::new("lscpu"))?,
            "governor": read(&cpu.join("cpu0/cpufreq/scaling_governor")),
            "boost": read(&cpu.join("cpufreq/boost")),
            "memory": read(Path::new("/proc/meminfo")).map(|text| {
                text.lines().take(3).map(str::to_owned).collect::<Vec<_>>()
            }),
            "load": load()?,
            "user_cargo_config": env::var_os("HOME")
                .and_then(|home| read(&Path::new(&home).join(".cargo/config.toml"))),
            "allocator": "mimalloc 0.1 in every worker, behind Counting where a variant says so",
        }))
    }
}

fn find_pin(repository: &Path) -> Result<Pinned> {
    let pin = fs::read_to_string(repository.join("checker/toolchain-pin.json"))?;
    let pin = serde_json::from_str::<Pin>(&pin)?;
    let home = env::var_os("BLOODLUST_PIN_HOME")
        .map_or_else(|| repository.join("_scratch/rustup-pin"), PathBuf::from);
    let name = format!("{}-{}", pin.channel, pin.host);
    let toolchain = Toolchain {
        sysroot: home.join("toolchains").join(name),
    };
    let version = text(Command::new(toolchain.program("rustc")).arg("-Vv"))
        .wrap_err("the build study needs the pinned toolchain, set BLOODLUST_PIN_HOME")?;
    ensure!(
        version.contains(&format!("commit-hash: {}", pin.commit)),
        "{home:?} has another compiler than the pin"
    );

    Ok(Pinned { toolchain, home })
}

/// Runs a program and returns its trimmed standard output
pub fn text(command: &mut Command) -> Result<String> {
    let output = command
        .output()
        .wrap_err_with(|| format!("cannot run {command:?}"))?;
    ensure!(
        output.status.success(),
        "{command:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

fn read(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|text| text.trim_end().to_owned())
}

/// Returns the load averages over 1, 5 and 15 minutes
pub fn load() -> Result<Vec<f64>> {
    fs::read_to_string("/proc/loadavg")?
        .split(' ')
        .take(3)
        .map(|value| Ok(value.parse()?))
        .collect()
}

/// Time over which the load of each core is compared
const WINDOW: Duration = Duration::from_millis(50);

/// Picks one logical CPU on each of the `count` physical cores that are least busy right now
pub fn quiet_cpus(count: usize) -> Result<Vec<usize>> {
    let before = busy_ticks()?;
    thread::sleep(WINDOW);
    let after = busy_ticks()?;

    let mut cores = BTreeMap::<String, (u64, usize)>::new();
    for (cpu, ticks) in &after {
        let siblings = format!("/sys/devices/system/cpu/cpu{cpu}/topology/thread_siblings_list");
        let core = cores
            .entry(fs::read_to_string(siblings)?)
            .or_insert((0, *cpu));
        core.0 += ticks.saturating_sub(before.get(cpu).copied().unwrap_or_default());
    }
    let mut cores = cores.into_values().collect::<Vec<_>>();
    cores.sort_unstable();
    ensure!(cores.len() >= count, "only {} physical cores", cores.len());

    Ok(cores.into_iter().take(count).map(|(_, cpu)| cpu).collect())
}

fn busy_ticks() -> Result<BTreeMap<usize, u64>> {
    fs::read_to_string("/proc/stat")?
        .lines()
        .filter_map(|line| {
            let (cpu, ticks) = line.strip_prefix("cpu")?.split_once(' ')?;
            Some((cpu.parse::<usize>().ok()?, ticks))
        })
        .map(|(cpu, ticks)| {
            let ticks = ticks
                .split_whitespace()
                .map(str::parse)
                .collect::<Result<Vec<u64>, _>>()?;
            // the fourth and fifth columns are idle time and time waiting for storage
            let idle = ticks.iter().skip(3).take(2).sum::<u64>();
            let total = ticks.iter().take(8).sum::<u64>();
            Ok((cpu, total - idle))
        })
        .collect()
}
