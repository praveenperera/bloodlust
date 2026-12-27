//! Contracts that nobody can judge completely, because each reaches a form that hides its target
//!
//! Most of these functions do nothing forbidden. They fail because that cannot be established

use std::{
    arch::asm,
    fs::File,
    os::fd::OwnedFd,
    pin::pin,
    task::{Context, Poll, Waker},
    thread::{self, JoinHandle},
    time::Instant,
};

use bl::contract;

/// Behavior chosen by the caller
pub trait Shade {
    /// Returns a color
    fn shade(&self) -> u32;
}

/// Calls a method of an unknown type
#[contract(effects())]
pub fn dynamic_dispatch(shader: &dyn Shade) -> u32 {
    shader.shade()
}

fn dark(value: u32) -> u32 {
    value / 2
}

fn light(value: u32) -> u32 {
    value * 2
}

/// Selects a function while it runs
#[contract(effects())]
pub fn function_pointer(night: bool, value: u32) -> u32 {
    let shade: fn(u32) -> u32 = if night { dark } else { light };
    shade(value)
}

unsafe extern "C" {
    safe fn abs(value: i32) -> i32;
}

/// Calls into another language
#[contract(effects())]
pub fn foreign_function(value: i32) -> i32 {
    abs(value)
}

/// Calls a function of the standard library that ships without a body or a rule
#[contract(effects())]
pub fn opaque_dependency() {
    thread::yield_now();
}

/// Closes a descriptor whose type no longer says that it was a file
#[contract(effects(fs))]
pub fn bare_descriptor(file: File) {
    drop(OwnedFd::from(file));
}

/// Hands work to another thread
#[contract(effects())]
pub fn task_spawn() -> JoinHandle<u32> {
    thread::spawn(|| 7)
}

/// Runs instructions that nobody models
#[contract(effects())]
pub fn inline_assembly() {
    // SAFETY: the instruction does nothing
    unsafe { asm!("nop", options(nomem, nostack, preserves_flags)) }
}

async fn ready() -> u32 {
    7
}

/// Polls a coroutine
#[contract(effects())]
pub fn polled_future() -> bool {
    let mut context = Context::from_waker(Waker::noop());
    matches!(pin!(ready()).poll(&mut context), Poll::Ready(7))
}

/// Type with a contract in the wrong place
pub trait Scene {
    /// A default body cannot put a contract on overrides
    #[contract(effects())]
    fn unsupported_root() -> u32 {
        7
    }
}

/// Combines a forbidden service with an unknown call, and must report both
#[contract(effects())]
pub fn forbidden_and_unknown(shade: fn(u32) -> u32) -> (Instant, u32) {
    (Instant::now(), shade(1))
}

/// Reads the processor counter
#[contract(effects())]
pub fn cycles() -> u64 {
    unsafe { core::arch::x86_64::_rdtsc() }
}

#[cfg(test)]
mod tests {
    use std::fs::File;

    use super::{
        Scene, Shade, bare_descriptor, dynamic_dispatch, foreign_function, function_pointer,
        inline_assembly, polled_future, task_spawn,
    };

    struct Flat;
    impl Scene for Flat {}

    impl Shade for Flat {
        fn shade(&self) -> u32 {
            3
        }
    }

    #[test]
    fn stable_rust_runs_what_the_check_cannot_judge() {
        assert_eq!(dynamic_dispatch(&Flat), 3);
        assert_eq!(
            [function_pointer(true, 4), function_pointer(false, 4)],
            [2, 8]
        );
        assert_eq!(foreign_function(-5), 5);
        bare_descriptor(File::open(env!("CARGO_MANIFEST_DIR")).unwrap());
        assert_eq!(task_spawn().join().unwrap(), 7);
        inline_assembly();
        assert!(polled_future());
        assert_eq!(Flat::unsupported_root(), 7);
    }
}
