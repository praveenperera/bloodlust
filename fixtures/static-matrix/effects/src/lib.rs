//! Contracts that are broken on purpose, one operation each
//!
//! Everything here compiles and runs on stable Rust. `checker/tests/e2e_matrix.rs` lists what the
//! separate check must report for every function

use std::{
    env, fs, io,
    net::{TcpStream, UdpSocket},
    ops::Add,
    path::Path,
    process::{Child, Command},
    time::Instant,
};

use bl::contract;
use matrix_support::{Animate, phase as shade, prelude::frame_origin};

/// Reads a file itself
#[contract(effects())]
pub fn direct_fs(path: &str) -> io::Result<Vec<u8>> {
    fs::read(path)
}

/// Reads a file through two functions of a dependency
#[contract(effects())]
pub fn two_hop_fs(path: &str) -> io::Result<Vec<u8>> {
    matrix_support::settings(path)
}

/// Reads the clock itself
#[contract(effects())]
pub fn direct_clock() -> Instant {
    Instant::now()
}

/// Reads the clock through two functions of a dependency
#[contract(effects())]
pub fn two_hop_clock() -> Instant {
    matrix_support::phase()
}

/// Uses an imported function under another name
#[contract(effects())]
pub fn function_alias() -> Instant {
    let tint = shade;
    tint()
}

/// Uses a function that a dependency exports twice
#[contract(effects())]
pub fn reexport() -> Instant {
    frame_origin()
}

/// Uses a macro whose expansion reads the clock
#[contract(effects())]
pub fn macro_expansion() -> Instant {
    matrix_support::stamp!()
}

/// Animation that keeps the default method
pub struct Idle;

impl Animate for Idle {}

/// Animation that replaces the default method
pub struct Looping;

impl Animate for Looping {
    fn start(&self) -> Instant {
        restart()
    }
}

fn restart() -> Instant {
    Instant::now()
}

/// Calls the default method of a trait
#[contract(effects())]
pub fn trait_default(animation: &Idle) -> Instant {
    animation.start()
}

/// Calls a method that replaces the default one
#[contract(effects())]
pub fn trait_override(animation: &Looping) -> Instant {
    animation.start()
}

/// Source of a time value
pub trait Clock {
    /// Returns the current value
    fn tick(&self) -> u64;
}

/// Clock that never moves
pub struct Fixed(pub u64);

/// Clock of the host
pub struct HostClock(pub Instant);

impl Clock for Fixed {
    fn tick(&self) -> u64 {
        self.0
    }
}

impl Clock for HostClock {
    fn tick(&self) -> u64 {
        self.0.elapsed().as_secs()
    }
}

fn sample<C: Clock>(clock: &C) -> u64 {
    clock.tick()
}

/// Holds, although it shares its helper with [`generic_host`]
#[contract(effects(), no_alloc(runtime))]
pub fn generic_fixed(clock: &Fixed) -> u64 {
    sample(clock)
}

/// Reaches the clock through its own instance of the helper
#[contract(effects())]
pub fn generic_host(clock: &HostClock) -> u64 {
    sample(clock)
}

fn apply<T>(body: impl FnOnce() -> T) -> T {
    body()
}

/// Passes a closure that reads the clock
#[contract(effects())]
pub fn invoked_closure(frame: u32) -> (u32, Instant) {
    apply(|| (frame, Instant::now()))
}

/// Moment whose operators and conversions read the clock
pub struct Moment(pub Instant);

impl Add<u32> for Moment {
    type Output = Instant;

    fn add(self, _: u32) -> Instant {
        Instant::now()
    }
}

impl From<u32> for Moment {
    fn from(_: u32) -> Self {
        Self(Instant::now())
    }
}

/// Uses an overloaded `+`
#[contract(effects())]
pub fn overloaded_operator(moment: Moment) -> Instant {
    moment + 1
}

/// Uses a conversion through `Into`
#[contract(effects())]
pub fn from_conversion(value: u32) -> Moment {
    value.into()
}

/// Reads the clock when it is dropped
pub struct Timed;

impl Drop for Timed {
    fn drop(&mut self) {
        let _ = Instant::now();
    }
}

/// Holds [`Timed`] two levels down
pub struct Layer {
    /// Unrelated value
    pub width: u32,
    /// Fields with the destructor
    pub parts: (u8, [Timed; 2]),
}

/// Drops a value whose nested fields have a destructor
#[contract(effects())]
pub fn nested_drop(_layer: Layer) {}

/// Allocates when it is dropped
pub struct Allocating;

impl Drop for Allocating {
    fn drop(&mut self) {
        // hiding the box keeps the release build from removing it
        std::hint::black_box(Box::new(7_u64));
    }
}

/// Drops its parameter after the runtime guard has closed, so only the static check fails
#[contract(effects(), no_alloc(runtime))]
pub fn allocating_parameter(_value: Allocating) {}

/// Reaches the clock from inside a cycle
#[contract(effects())]
pub fn recursion_with_sink(depth: u32) -> Instant {
    descend(depth)
}

fn descend(depth: u32) -> Instant {
    if depth == 0 {
        Instant::now()
    } else {
        ascend(depth - 1)
    }
}

fn ascend(depth: u32) -> Instant {
    descend(depth)
}

/// Declares the clock that it reads, so it holds
#[contract(effects(clock))]
pub fn declared_leaf() -> Instant {
    Instant::now()
}

/// Inherits the clock of a callee that is allowed to use it
#[contract(effects())]
pub fn stricter_parent() -> Instant {
    declared_leaf()
}

/// Opens a connection on a branch that no test takes
#[contract(effects())]
pub fn net_tcp(connect: bool) -> Option<io::Result<TcpStream>> {
    connect.then(|| TcpStream::connect("127.0.0.1:9"))
}

/// Opens a socket on a branch that no test takes
#[contract(effects())]
pub fn net_udp(bind: bool) -> Option<io::Result<UdpSocket>> {
    bind.then(|| UdpSocket::bind("127.0.0.1:0"))
}

/// Prints a line
#[contract(effects())]
pub fn stdio_print(frame: u32) {
    println!("frame {frame}");
}

/// Reads an environment variable
#[contract(effects())]
pub fn env_var() -> Result<String, env::VarError> {
    env::var("MATRIX_THEME")
}

/// Starts a process
#[contract(effects())]
pub fn process_spawn(command: &mut Command) -> io::Result<Child> {
    command.spawn()
}

/// Reads the clock behind a name that says so, without being the standard function
pub fn now() -> Instant {
    Instant::now()
}

/// Reads a file behind the name of a pure function
pub fn read(path: &str) -> io::Result<Vec<u8>> {
    fs::read(path)
}

/// Calls a user function that is named like a builtin one
#[contract(effects())]
pub fn deceptive_now() -> Instant {
    now()
}

/// Calls a user function that is named like a builtin one
#[contract(effects())]
pub fn deceptive_read(path: &str) -> io::Result<Vec<u8>> {
    read(path)
}

/// Copies the paths of the real instrumentation, which must not exempt it
pub mod bloodlust {
    /// Same path as the instrumentation
    pub mod meter {
        use std::time::Instant;

        /// Reads the clock under the name of the real entry point
        pub fn enter_budget() -> Instant {
            Instant::now()
        }
    }
}

/// Calls the namesake of the instrumentation
#[contract(effects())]
pub fn deceptive_bloodlust() -> Instant {
    bloodlust::meter::enter_budget()
}

/// Reads the clock when it is cloned
pub struct Copied;

impl Clone for Copied {
    fn clone(&self) -> Self {
        let _ = Instant::now();
        Self
    }
}

/// Runs a clone inside a known allocation
#[contract(effects())]
pub fn callback_in_allocation(values: &[Copied]) -> Vec<Copied> {
    values.to_vec()
}

/// Reads the clock when it is used as a path
pub struct Located<'a>(pub &'a str);

impl AsRef<Path> for Located<'_> {
    fn as_ref(&self) -> &Path {
        let _ = Instant::now();
        Path::new(self.0)
    }
}

/// Runs a conversion inside a permitted file read
#[contract(effects(fs))]
pub fn callback_in_conversion(path: Located<'_>) -> io::Result<Vec<u8>> {
    fs::read(path)
}

/// Checks a path without declaring the file service
#[contract(effects())]
pub fn file_exists(path: &str) -> io::Result<bool> {
    fs::exists(path)
}

/// The first call reads the clock
#[contract(effects())]
pub fn first_clock() -> Instant {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *START.get_or_init(Instant::now)
}

/// The initializer is stored as a function pointer in a shared static
#[contract(effects())]
pub fn lazy_clock() -> Instant {
    static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
    *START
}

/// The first access on each thread reads the clock
#[contract(effects())]
pub fn local_clock() -> Instant {
    thread_local! { static START: Instant = Instant::now(); }
    START.with(|value| *value)
}

/// Catching a panic leaves the service visible
#[contract(effects())]
pub fn guarded_clock() -> std::thread::Result<Instant> {
    std::panic::catch_unwind(Instant::now)
}

/// A caught overflow returns a panic payload before the budget guard closes
#[contract(effects(), no_alloc(runtime))]
pub fn guarded_sum(a: u32, b: u32) -> std::thread::Result<u32> {
    std::panic::catch_unwind(|| a.checked_add(b).unwrap())
}
