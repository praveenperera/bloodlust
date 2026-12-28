//! Library of every measured program: runs a function on a painted stack, one instruction at a time
//!
//! The processor raises a trap after each instruction, and the handler notes the stack pointer and
//! the address of the next instruction. The paint also shows writes below the stack pointer
//!
//! A read below the stack pointer leaves no trace, and neither does a write of the painted value.
//! The measured use can therefore be smaller than the real one, but never larger

use std::{
    arch::asm,
    ptr::{addr_of, addr_of_mut, null_mut},
    sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed},
};

/// Function that can be measured
pub type Entry = fn(u64) -> u64;

const STACK: usize = 1 << 18;
const CODE: usize = 1 << 21;
/// Later instructions run at full speed, where only the paint shows their use
const STEPS: u64 = 4000;
const SIGTRAP: i32 = 5;
const SA_SIGINFO: i32 = 4;
const SA_ONSTACK: i32 = 0x0800_0000;
const TRAP_FLAG: u64 = 0x100;

/// Positions of registers in the context of a signal, in words
const CONTEXT_REGISTERS: usize = 5;
const RSP: usize = CONTEXT_REGISTERS + 15;
const RIP: usize = CONTEXT_REGISTERS + 16;
const FLAGS: usize = CONTEXT_REGISTERS + 17;

#[repr(align(65536))]
struct Stack(#[expect(dead_code)] [u8; STACK]);

#[repr(C)]
struct Action {
    handler: usize,
    mask: [u64; 16],
    flags: i32,
    restorer: usize,
}

#[repr(C)]
struct SignalStack {
    start: *mut u8,
    flags: i32,
    size: usize,
}

unsafe extern "C" {
    static __ehdr_start: u8;
    fn sigaction(signal: i32, action: *const Action, old: *mut Action) -> i32;
    fn sigaltstack(stack: *const SignalStack, old: *mut SignalStack) -> i32;
}

static mut PAINTED: Stack = Stack([0; STACK]);
static mut HANDLER: Stack = Stack([0; STACK]);
static LOWEST: AtomicU64 = AtomicU64::new(0);
static TAKEN: AtomicU64 = AtomicU64::new(0);
static LEFT_FILE: AtomicBool = AtomicBool::new(false);
static EXECUTED: [AtomicU8; CODE / 8] = [const { AtomicU8::new(0) }; CODE / 8];

fn top() -> u64 {
    addr_of!(PAINTED) as u64 + STACK as u64
}

unsafe extern "C" fn step(_: i32, _: *const u8, context: *mut u64) {
    // SAFETY: the kernel passes the context of the interrupted code
    let (stack_pointer, next) = unsafe { (*context.add(RSP), *context.add(RIP)) };
    if stack_pointer >= top() || TAKEN.fetch_add(1, Relaxed) == STEPS {
        // SAFETY: as above, and the next instruction runs without a trap
        unsafe { *context.add(FLAGS) &= !TRAP_FLAG };
        return;
    }
    LOWEST.fetch_min(stack_pointer, Relaxed);
    let address = next.wrapping_sub(addr_of!(__ehdr_start) as u64) as usize;
    match EXECUTED.get(address / 8) {
        Some(byte) => {
            byte.fetch_or(1 << (address % 8), Relaxed);
        }
        None => LEFT_FILE.store(true, Relaxed),
    }
}

/// Runs each function with each input and prints its largest use and the code that ran
pub fn all(entries: &[(&str, Entry)], inputs: &[u64]) {
    // SAFETY: both structs have the layout of the C library, and the stacks live forever
    unsafe {
        let stack = SignalStack {
            start: addr_of_mut!(HANDLER).cast(),
            flags: 0,
            size: STACK,
        };
        assert_eq!(sigaltstack(&stack, null_mut()), 0);
        let action = Action {
            handler: step as *const () as usize,
            mask: [0; 16],
            flags: SA_SIGINFO | SA_ONSTACK,
            restorer: 0,
        };
        assert_eq!(sigaction(SIGTRAP, &action, null_mut()), 0);
    }
    for (name, entry) in entries {
        for byte in &EXECUTED {
            byte.store(0, Relaxed);
        }
        LEFT_FILE.store(false, Relaxed);
        let depth = inputs.iter().map(|&input| measure(*entry, input)).max();
        let code = EXECUTED
            .iter()
            .enumerate()
            .flat_map(|(index, byte)| {
                let byte = byte.load(Relaxed);
                (0..8)
                    .filter(move |bit| byte >> bit & 1 != 0)
                    .map(move |bit| format!("{:x}", index * 8 + bit))
            })
            .collect::<Vec<_>>();
        println!(
            "{name} {} {} {}",
            depth.unwrap(),
            LEFT_FILE.load(Relaxed),
            code.join(",")
        );
    }
}

/// Returns the bytes between the stack pointer on entry and the lowest use
fn measure(entry: Entry, input: u64) -> u64 {
    let on_entry = top() - 8;
    let mut results = [0; 2];
    let mut lowest = on_entry;
    // a write can match one paint, but not both
    for (paint, result) in [0xa5, 0x5a].into_iter().zip(&mut results) {
        // SAFETY: nothing else uses this stack, and the called function returns to this place
        unsafe {
            addr_of_mut!(PAINTED).cast::<u8>().write_bytes(paint, STACK);
            LOWEST.store(on_entry, Relaxed);
            TAKEN.store(0, Relaxed);
            asm!(
                "mov r12, rsp",
                "mov rsp, r14",
                "pushfq",
                "or qword ptr [rsp], 0x100",
                "popfq",
                "call r13",
                "mov rsp, r12",
                in("r14") top(),
                in("r13") entry as usize,
                inlateout("rdi") input => _,
                out("r12") _,
                lateout("rax") *result,
                clobber_abi("C"),
            );
            let start = addr_of!(PAINTED).cast::<u8>();
            let changed = (0..STACK).find(|&index| *start.add(index) != paint);
            lowest = lowest
                .min(LOWEST.load(Relaxed))
                .min(start as u64 + changed.expect("the return address") as u64);
        }
    }
    assert_eq!(results[0], results[1], "the function reads its own paint");

    on_entry - lowest
}
