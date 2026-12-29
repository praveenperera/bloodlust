//! Functions that can start a panic, each next to a similar one that cannot
//!
//! `main` runs the function with the given name on a few numbers. The panic hook prints a line, so a
//! test sees every panic that starts, also one that is caught or that aborts

#![allow(unconditional_recursion)]

use std::{
    arch::asm,
    cell::{Cell, RefCell},
    env,
    fmt::Write,
    hint::black_box,
    panic::{self, AssertUnwindSafe},
    process,
    rc::Rc,
};

#[entry]
#[inline(never)]
fn explicit(n: u64) -> u64 {
    if n == 3 {
        panic!("three")
    }
    n
}

#[entry]
#[inline(never)]
fn explicit_not(n: u64) -> u64 {
    if n == 3 { 0 } else { n }
}

#[entry]
#[inline(never)]
fn formatted(n: u64) -> u64 {
    assert!(n < 1000, "{n} is too large");
    n
}

fn option(n: u64) -> Option<u64> {
    (black_box(n) != 3).then_some(n)
}

#[entry]
#[inline(never)]
fn unwrapped(n: u64) -> u64 {
    option(n).unwrap()
}

#[entry]
#[inline(never)]
fn unwrapped_not(n: u64) -> u64 {
    option(n).unwrap_or(1)
}

#[entry]
#[inline(never)]
fn expected(n: u64) -> u64 {
    u64::from(u8::try_from(n).expect("a byte"))
}

#[entry]
#[inline(never)]
fn expected_not(n: u64) -> u64 {
    u64::from(u8::try_from(n).unwrap_or(u8::MAX))
}

static WORDS: [u64; 4] = [1, 2, 3, 4];

#[entry]
#[inline(never)]
fn index(n: u64) -> u64 {
    black_box(&WORDS[..])[n as usize]
}

#[entry]
#[inline(never)]
fn index_not(n: u64) -> u64 {
    black_box(&WORDS[..]).get(n as usize).copied().unwrap_or(0)
}

/// The compiler proves this index
#[entry]
#[inline(never)]
fn index_masked(n: u64) -> u64 {
    WORDS[n as usize % 4]
}

#[entry]
#[inline(never)]
fn range(n: u64) -> u64 {
    black_box(&WORDS[..])[1..n as usize].len() as u64
}

#[entry]
#[inline(never)]
fn range_not(n: u64) -> u64 {
    black_box(&WORDS[..]).get(1..n as usize).map_or(0, |part| part.len() as u64)
}

#[entry]
#[inline(never)]
fn boundary(n: u64) -> u64 {
    black_box("æææ").split_at(n as usize).0.len() as u64
}

#[entry]
#[inline(never)]
fn boundary_not(n: u64) -> u64 {
    black_box("æææ").split_at_checked(n as usize).map_or(0, |(left, _)| left.len() as u64)
}

#[entry]
#[inline(never)]
fn division(n: u64) -> u64 {
    1000 / n
}

#[entry]
#[inline(never)]
fn division_not(n: u64) -> u64 {
    1000u64.checked_div(n).unwrap_or(0)
}

#[entry]
#[inline(never)]
fn arithmetic(n: u64) -> u64 {
    n.strict_add(1)
}

#[entry]
#[inline(never)]
fn arithmetic_not(n: u64) -> u64 {
    n.wrapping_add(1)
}

#[entry]
#[inline(never)]
fn copied(n: u64) -> u64 {
    let mut words = [0; 4];
    words[..(n % 5) as usize].copy_from_slice(&black_box(&WORDS[..])[..3]);
    words[0]
}

#[entry]
#[inline(never)]
fn copied_not(n: u64) -> u64 {
    let mut words = [0; 4];
    words.copy_from_slice(black_box(&WORDS));
    words[0] ^ n
}

/// The payload is no message, so no format machinery is involved
#[entry]
#[inline(never)]
fn payload(n: u64) -> u64 {
    if n == 3 {
        panic::panic_any(n)
    }
    n
}

/// Starts to unwind without the panic hook
#[entry]
#[inline(never)]
fn resumed(n: u64) -> u64 {
    if n == 3 {
        println!("panic resumed");
        panic::resume_unwind(Box::new(n))
    }
    n
}

struct Bomb(u64);

impl Drop for Bomb {
    fn drop(&mut self) {
        assert_ne!(black_box(self.0), 3);
    }
}

#[entry]
#[inline(never)]
fn dropped(n: u64) -> u64 {
    let bomb = Bomb(n);
    black_box(&bomb).0
}

struct Dud(u64);

impl Drop for Dud {
    fn drop(&mut self) {
        black_box(self.0);
    }
}

#[entry]
#[inline(never)]
fn dropped_not(n: u64) -> u64 {
    let dud = Dud(n);
    black_box(&dud).0
}

#[inline(never)]
fn apply(n: u64, callback: impl Fn(u64) -> u64) -> u64 {
    callback(n) ^ 1
}

#[entry]
#[inline(never)]
fn callback(n: u64) -> u64 {
    apply(n, |n| 7 / n)
}

#[entry]
#[inline(never)]
fn callback_not(n: u64) -> u64 {
    apply(n, |n| n / 7)
}

/// The panic becomes an abort at the edge of this function
#[inline(never)]
extern "C" fn foreign_abi(n: u64) -> u64 {
    7 / n
}

#[entry]
#[inline(never)]
fn aborted(n: u64) -> u64 {
    foreign_abi(n)
}

#[inline(never)]
extern "C" fn foreign_abi_not(n: u64) -> u64 {
    n / 7
}

#[entry]
#[inline(never)]
fn aborted_not(n: u64) -> u64 {
    foreign_abi_not(n)
}

#[entry]
#[inline(never)]
fn caught(n: u64) -> u64 {
    panic::catch_unwind(|| 7 / black_box(n)).unwrap_or(0)
}

#[entry]
#[inline(never)]
fn caught_not(n: u64) -> u64 {
    panic::catch_unwind(|| black_box(n) / 7).unwrap_or(0)
}

#[entry]
#[inline(never)]
fn recursion(n: u64) -> u64 {
    match n % 16 {
        0 => 0,
        5 => 7 / black_box(n - n),
        _ => black_box(recursion(n - 1)) + 1,
    }
}

#[entry]
#[inline(never)]
fn recursion_not(n: u64) -> u64 {
    if n % 16 == 0 { 0 } else { black_box(recursion_not(n - 1)) + 1 }
}

/// The second function gives back a register of the caller only on one path, and the first one is
/// followed before that is known
#[entry]
#[inline(never)]
fn mutual(n: u64) -> u64 {
    if n % 16 == 0 { 1 } else { black_box(mutual_other(n - 1)) ^ n }
}

#[inline(never)]
fn mutual_other(n: u64) -> u64 {
    if n % 16 == 0 { WORDS[n as usize / 16] } else { black_box(mutual(n - 1)) ^ n }
}

#[entry]
#[inline(never)]
fn mutual_not(n: u64) -> u64 {
    if n % 16 == 0 { 1 } else { black_box(mutual_not_other(n - 1)) ^ n }
}

#[inline(never)]
fn mutual_not_other(n: u64) -> u64 {
    if n % 16 == 0 { WORDS[n as usize / 16 % 4] } else { black_box(mutual_not(n - 1)) ^ n }
}

#[entry]
#[inline(never)]
fn borrowed(n: u64) -> u64 {
    let cell = RefCell::new(n);
    let held = (n == 3).then(|| cell.borrow_mut());
    let read = *black_box(&cell).borrow();
    drop(held);
    read
}

#[entry]
#[inline(never)]
fn borrowed_not(n: u64) -> u64 {
    let cell = Cell::new(n);
    black_box(&cell).replace(1)
}

/// Copies through the C library, which cannot call back
#[entry]
#[inline(never)]
fn library_copy(n: u64) -> u64 {
    let bytes = [n as u8; 8192];
    let copy = *black_box(&bytes);
    u64::from(black_box(&copy)[3])
}

#[entry]
#[inline(never)]
fn library_other(n: u64) -> u64 {
    unsafe extern "C" {
        safe fn getpagesize() -> i32;
    }
    getpagesize() as u64 ^ n
}

#[entry]
#[inline(never)]
fn library_math(n: u64) -> u64 {
    let x = n as f64;
    (x.sin() + x.exp().ln() + x.powf(1.5) + (x as f32).tan() as f64) as u64
}

/// The library can report an error of this one through `matherr`, which a program can define
#[entry]
#[inline(never)]
fn library_math_other(n: u64) -> u64 {
    (n as f64).atan2(3.0) as u64
}

/// The program can replace the target while it runs
static mut TARGET: fn(u64) -> u64 = explicit_not;

#[entry]
#[inline(never)]
fn pointer(n: u64) -> u64 {
    // SAFETY: the program has one thread
    unsafe { TARGET(n) ^ 1 }
}

type Compare = unsafe extern "C" fn(*const u8, *const u8, usize) -> i32;

unsafe extern "C" {
    fn memcmp(left: *const u8, right: *const u8, size: usize) -> i32;
    static INSIDE_IMPORT: Compare;
}

// SAFETY: the name and the section belong to this program
core::arch::global_asm!(
    ".section .data.rel.ro.inside_import, \"aw\", @progbits",
    ".p2align 3",
    ".globl INSIDE_IMPORT",
    "INSIDE_IMPORT: .quad memcmp + 4",
    ".text",
);

/// Has the signature of the import beside it and starts a panic
unsafe extern "C" fn compare_and_panic(_: *const u8, _: *const u8, size: usize) -> i32 {
    let _ = panic::catch_unwind(|| assert!(size == 0, "local"));
    0
}

static IMPORT_FIRST: [Compare; 2] = [memcmp, compare_and_panic];
static IMPORT_SECOND: [Compare; 2] = [compare_and_panic, memcmp];

/// Chooses a constant slot without a jump and calls what is in it
fn call_one_of(usual: &'static Compare, other: &'static Compare, n: u64) -> u64 {
    let bytes = [n as u8; 8];
    let mut result = 0u64;
    // SAFETY: both functions follow the ABI, and their pointers name one readable byte
    unsafe {
        asm!(
            "cmp {n}, 3",
            "cmove r8, {other}",
            "call qword ptr [r8]",
            n = in(reg) n,
            inout("r8") std::ptr::from_ref(usual) => _,
            other = in(reg) std::ptr::from_ref(other),
            inout("rdi") bytes.as_ptr() => _,
            inout("rsi") bytes.as_ptr() => _,
            inout("rdx") 1usize => _,
            inout("rax") result,
            clobber_abi("C"),
        );
    }
    result
}

/// Calls the C library or a function that panics, in both orders of their slots
#[entry]
#[inline(never)]
fn import_first(n: u64) -> u64 {
    call_one_of(&IMPORT_FIRST[0], &IMPORT_FIRST[1], n)
}

#[entry]
#[inline(never)]
fn import_second(n: u64) -> u64 {
    call_one_of(&IMPORT_SECOND[1], &IMPORT_SECOND[0], n)
}

/// Would continue inside of a reviewed import, on a path that no input takes
#[entry]
#[inline(never)]
fn import_with_offset(n: u64) -> u64 {
    let stack: u64;
    // SAFETY: this only reads the stack pointer, which is never zero
    unsafe { asm!("mov {}, rsp", out(reg) stack, options(nomem, nostack, preserves_flags)) };
    if stack != 0 {
        return n;
    }
    // SAFETY: nothing gets here
    unsafe { INSIDE_IMPORT(&0, &0, 1) as u64 }
}

/// A panic that is found although other code on the way is unknown
#[entry]
#[inline(never)]
fn pointer_and_panic(n: u64) -> u64 {
    // SAFETY: the program has one thread
    7 / unsafe { TARGET(n) }
}

#[entry]
#[inline(never)]
fn stopped(n: u64) -> u64 {
    if n == 3000 {
        process::abort()
    }
    n
}

#[entry]
#[inline(never)]
fn illegal(n: u64) -> u64 {
    if n == 3000 {
        // SAFETY: the instruction ends the program
        unsafe { asm!("ud2", options(noreturn)) }
    }
    n
}

#[entry]
#[inline(never)]
fn breakpoint(n: u64) -> u64 {
    if n == 3000 {
        // SAFETY: the instruction stops the program for a debugger
        unsafe { asm!("int3") }
    }
    n
}

/// A failed allocation runs a hook that the program can replace
#[entry]
#[inline(never)]
fn allocated(n: u64) -> u64 {
    black_box(vec![n; 9])[3]
}

#[entry]
#[inline(never)]
fn allocated_not(n: u64) -> u64 {
    let mut words = Vec::<u64>::new();
    if words.try_reserve_exact(9).is_err() {
        return 0;
    }
    black_box(&words).capacity() as u64 ^ n
}

/// There is always enough room, but the compiler keeps the code that asks for more
#[entry]
#[inline(never)]
fn within_capacity(n: u64) -> u64 {
    let mut words = Vec::new();
    if words.try_reserve_exact(9).is_err() {
        return 0;
    }
    words.push(n);
    black_box(&words).first().copied().unwrap_or(0)
}

static mut SHARED: Option<Rc<u64>> = None;

/// The counter stops the program before it can overflow
#[entry]
#[inline(never)]
fn counted(n: u64) -> u64 {
    // SAFETY: the program has one thread
    let shared = unsafe { &*&raw const SHARED };
    shared.as_ref().map_or(n, |shared| *black_box(Rc::clone(shared)))
}

struct Text([u8; 64], usize);

impl Write for Text {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        let end = self.1 + text.len();
        let target = self.0.get_mut(self.1..end).ok_or(std::fmt::Error)?;
        target.copy_from_slice(text.as_bytes());
        self.1 = end;
        Ok(())
    }
}

#[entry]
#[inline(never)]
fn written(n: u64) -> u64 {
    let mut text = Text([0; 64], 0);
    match write!(text, "{n}") {
        Ok(()) => text.1 as u64,
        Err(_) => 0,
    }
}

#[cold]
#[inline(never)]
fn fail(at: &'static panic::Location<'static>) -> ! {
    panic!("called from {at}")
}

#[track_caller]
#[inline(never)]
fn need(n: u64) {
    if n == 3 {
        fail(panic::Location::caller())
    }
}

#[entry]
#[inline(never)]
fn located(n: u64) -> u64 {
    need(n);
    n
}

#[entry]
#[inline(never)]
fn located_known(n: u64) -> u64 {
    if n == 3 {
        fail(panic::Location::caller())
    }
    n
}

/// One path uses the caller's line and another has its own
#[track_caller]
#[inline(never)]
fn choose(n: u64) -> ! {
    if n == 3 {
        fail(panic::Location::caller())
    }
    panic!("at caller")
}

#[entry]
#[inline(never)]
fn located_both(n: u64) -> u64 {
    choose(n)
}

#[inline(never)]
fn fill(slot: &mut u64, n: u64) {
    *slot = n;
}

/// A write in a leaf must invalidate the caller's saved zero
#[entry]
#[inline(never)]
fn filled(n: u64) -> u64 {
    let mut x = 0;
    fill(&mut x, n);
    if x == 5 {
        panic!("filled")
    }
    x
}

#[inline(never)]
fn helper(n: u64) -> u64 {
    if black_box(n) == 3 {
        panic!("helper")
    }
    n.wrapping_mul(3)
}

/// The second call becomes a jump into the helper
#[entry]
#[inline(never)]
fn twice(n: u64) -> u64 {
    let a = helper(n);
    helper(a)
}

#[inline(never)]
fn raw(n: u64) -> u64 {
    if n == 4 {
        panic!("inside raw")
    }
    // SAFETY: Linux x86-64 getpid takes no arguments and clobbers rax, rcx and r11
    unsafe { asm!("syscall", inout("rax") 39u64 => _, out("rcx") _, out("r11") _) };
    n
}

#[entry]
#[inline(never)]
fn kernel(n: u64) -> u64 {
    let a = raw(n);
    if a == 5 {
        panic!("after raw")
    }
    a
}

/// Runs one function, or prints the names of all without an argument
fn main() {
    const FUNCTIONS: [(&str, fn(u64) -> u64); 59] = [
        ("kernel", kernel),
        ("twice", twice),
        ("located", located),
        ("located_known", located_known),
        ("located_both", located_both),
        ("filled", filled),
        ("explicit", explicit),
        ("explicit_not", explicit_not),
        ("formatted", formatted),
        ("unwrapped", unwrapped),
        ("unwrapped_not", unwrapped_not),
        ("expected", expected),
        ("expected_not", expected_not),
        ("index", index),
        ("index_not", index_not),
        ("index_masked", index_masked),
        ("range", range),
        ("range_not", range_not),
        ("boundary", boundary),
        ("boundary_not", boundary_not),
        ("division", division),
        ("division_not", division_not),
        ("arithmetic", arithmetic),
        ("arithmetic_not", arithmetic_not),
        ("copied", copied),
        ("copied_not", copied_not),
        ("payload", payload),
        ("resumed", resumed),
        ("dropped", dropped),
        ("dropped_not", dropped_not),
        ("callback", callback),
        ("callback_not", callback_not),
        ("aborted", aborted),
        ("aborted_not", aborted_not),
        ("caught", caught),
        ("caught_not", caught_not),
        ("recursion", recursion),
        ("recursion_not", recursion_not),
        ("mutual", mutual),
        ("mutual_not", mutual_not),
        ("borrowed", borrowed),
        ("borrowed_not", borrowed_not),
        ("library_copy", library_copy),
        ("library_other", library_other),
        ("library_math", library_math),
        ("library_math_other", library_math_other),
        ("pointer", pointer),
        ("pointer_and_panic", pointer_and_panic),
        ("import_first", import_first),
        ("import_second", import_second),
        ("import_with_offset", import_with_offset),
        ("stopped", stopped),
        ("illegal", illegal),
        ("breakpoint", breakpoint),
        ("allocated", allocated),
        ("allocated_not", allocated_not),
        ("within_capacity", within_capacity),
        ("counted", counted),
        ("written", written),
    ];

    unsafe extern "C" {
        fn prctl(option: i32, value: u64) -> i32;
    }
    // an abort is expected here, and a core dump of each would take most of the time
    // SAFETY: the option only turns off core dumps of this process
    unsafe { prctl(4, 0) };
    let Some(name) = env::args().nth(1) else {
        return FUNCTIONS.iter().for_each(|(name, _)| println!("{name}"));
    };
    let (_, function) = FUNCTIONS.iter().find(|(known, _)| *known == name).unwrap();
    panic::set_hook(Box::new(|info| println!("panic {}", info.location().unwrap())));
    for n in [0, 1, 2, 3, 4, 5, 6, 7, 64, 100, 255, 256, 1000, u64::MAX] {
        println!("call");
        let _ = panic::catch_unwind(AssertUnwindSafe(|| black_box(function)(n)));
    }
    // SAFETY: as above
    unsafe {
        TARGET = black_box(explicit);
        SHARED = Some(Rc::new(1));
    }
    println!("done");
}
