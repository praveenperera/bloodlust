//! Contracts that forbid waiting, next to operations that wait, may wait or cannot be judged

pub mod everyday;

use std::{
    alloc::{AllocError, Allocator, Global, Layout},
    arch::asm,
    cell::RefCell,
    env,
    fs::File,
    hint,
    io::{self, Read},
    net::TcpStream,
    panic::{AssertUnwindSafe, catch_unwind},
    process,
    ptr::NonNull,
    sync::{
        Barrier, Condvar, LazyLock, Mutex, MutexGuard, OnceLock, RwLock, RwLockReadGuard,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{Receiver, Sender, SyncSender, TryRecvError},
    },
    thread::{self, JoinHandle, Thread},
    time::Duration,
};

use bl::contract;
use matrix_engine::Tail;

/// Adds to a shared counter
#[contract(effects(), no_block)]
pub fn atomic_add(counter: &AtomicU32) -> u32 {
    counter.fetch_add(1, Ordering::Relaxed)
}

/// Takes a lock only when it is free, and wakes a waiting thread when it lets go
#[contract(effects(), no_block)]
pub fn try_lock(value: &Mutex<u32>) -> Option<u32> {
    value.try_lock().ok().map(|value| *value)
}

/// Repeats until another thread sets the flag, which is no wait in the sense of the clause
#[contract(effects(), no_block)]
pub fn spin(ready: &AtomicBool) {
    while !ready.load(Ordering::Acquire) {
        hint::spin_loop();
    }
}

/// Takes a lock
#[contract(effects(), no_block)]
pub fn mutex(value: &Mutex<u32>) -> u32 {
    value.lock().map_or(0, |value| *value)
}

/// Shares a lock with other readers
#[contract(effects(), no_block)]
pub fn rwlock(value: &RwLock<u32>) -> u32 {
    value.read().map_or(0, |value| *value)
}

/// Takes a lock from all readers
#[contract(effects(), no_block)]
pub fn rwlock_write(value: &RwLock<u32>) {
    if let Ok(mut value) = value.write() {
        *value += 1;
    }
}

/// Waits for a signal
#[contract(effects(), no_block)]
pub fn condvar<'a>(signal: &Condvar, guard: MutexGuard<'a, u32>) -> Option<MutexGuard<'a, u32>> {
    signal.wait(guard).ok()
}

/// Waits for a signal or for the time to run out
#[contract(effects(), no_block)]
pub fn condvar_timeout(signal: &Condvar, guard: MutexGuard<'_, u32>) -> bool {
    signal
        .wait_timeout(guard, Duration::from_millis(1))
        .is_ok_and(|(_, result)| result.timed_out())
}

/// Waits for a timer
#[contract(effects(), no_block)]
pub fn sleep() {
    thread::sleep(Duration::from_millis(1));
}

/// Waits for another thread to wake this one
#[contract(effects(), no_block)]
pub fn park() {
    thread::park();
}

/// Waits for another thread to wake this one or for a timer
#[contract(effects(), no_block)]
pub fn park_timeout() {
    thread::park_timeout(Duration::from_millis(1));
}

/// Waits for the end of another thread
#[contract(effects(), no_block)]
pub fn join(worker: JoinHandle<u32>) -> u32 {
    worker.join().unwrap_or(0)
}

/// Waits for a message
#[contract(effects(), no_block)]
pub fn recv(queue: &Receiver<u32>) -> Option<u32> {
    queue.recv().ok()
}

/// Looks for a message, and takes a lock inside the channel
#[contract(effects(), no_block)]
pub fn try_recv(queue: &Receiver<u32>) -> Result<u32, TryRecvError> {
    queue.try_recv()
}

/// Leaves a message in an unlimited channel, and takes a lock to wake its receiver
#[contract(effects(), no_block)]
pub fn send(queue: &Sender<u32>) -> bool {
    queue.send(1).is_ok()
}

/// Waits for room in a channel
#[contract(effects(), no_block)]
pub fn sync_send(queue: &SyncSender<u32>) -> bool {
    queue.send(1).is_ok()
}

/// Waits for the first initializer to end
#[contract(effects(), no_block)]
pub fn once_lock(value: &OnceLock<u32>) -> u32 {
    *value.get_or_init(|| 1)
}

/// Waits for all other threads
#[contract(effects(), no_block)]
pub fn barrier(gate: &Barrier) -> bool {
    gate.wait().is_leader()
}

static TABLE: LazyLock<u32> = LazyLock::new(|| 7);

/// Waits for the first use to end
#[contract(effects(), no_block)]
pub fn lazy_lock() -> u32 {
    *TABLE
}

/// Starts a thread, which needs a stack from the operating system
#[contract(effects(), no_block)]
pub fn scope(value: &AtomicU32) {
    thread::scope(|_| value.store(1, Ordering::Relaxed));
}

/// Reads a file two calls down in a dependency. The service is declared and the wait is not
#[contract(effects(fs), no_block)]
pub fn hidden_file() -> io::Result<Vec<u8>> {
    matrix_engine::preset("preset.bin")
}

/// Ends with the destructor of a dependency
#[contract(effects(), no_block)]
pub fn park_in_drop(out: &mut [f32]) {
    let _tail = Tail;
    out.fill(0.0);
}

/// Unwinds through the destructor of a dependency
#[contract(effects(), no_block)]
pub fn park_in_cleanup(out: &mut [f32], from: usize) {
    let tail = Tail;
    out[from] = 0.0;
    std::mem::forget(tail);
}

/// Runs a callback here, even though a panic cannot leave it
#[contract(effects(), no_block)]
pub fn caught(value: &Mutex<u32>) -> thread::Result<u32> {
    catch_unwind(AssertUnwindSafe(|| value.lock().map_or(0, |value| *value)))
}

/// Mixes with the code of a dependency
#[contract(effects(), no_alloc(runtime), no_block)]
pub fn dependency(out: &mut [f32], voice: &[f32]) {
    matrix_engine::mix(out, voice, 0.5);
}

/// Closes a file, which can write back what the system still holds
#[contract(effects(fs), no_block)]
pub fn close_file(file: File) {
    drop(file);
}

/// Prints a line, which needs the lock of the stream and a reader at the other end
#[contract(effects(stdio), no_block)]
pub fn print() {
    println!("mix");
}

/// Reads from a peer. The type of the socket does not say whether it returns at once
#[contract(effects(net), no_block)]
pub fn receive(mut peer: &TcpStream, into: &mut [u8]) -> io::Result<usize> {
    peer.read(into)
}

/// Ends the program after the cleanup of the standard library
#[contract(effects(), no_block)]
pub fn exit() {
    process::exit(0);
}

/// Ends the program at once
#[contract(effects(), no_block)]
pub fn abort() {
    process::abort();
}

/// Reads a variable behind the lock of the environment
#[contract(effects(env), no_block)]
pub fn variable() -> bool {
    env::var_os("PRESET").is_some()
}

/// Reads the arguments, an operation whose waits nobody reviewed
#[contract(effects(env), no_block)]
pub fn arguments() -> usize {
    env::args().count()
}

/// Reads the arguments without a promise about waiting
#[contract(effects(env))]
pub fn arguments_without_promise() -> usize {
    env::args().count()
}

unsafe extern "C" {
    safe fn getpid() -> i32;
}

/// Calls into another language
#[contract(effects(), no_block)]
pub fn foreign() -> i32 {
    getpid()
}

/// Calls an operation without a body or a rule
#[contract(effects(), no_block)]
pub fn yield_now() {
    thread::yield_now();
}

/// Runs instructions that promise to depend only on their operands, which excludes no wait
#[contract(effects(), no_block)]
pub fn pure_assembly(value: u32) -> u32 {
    double(value)
}

/// Runs the same instructions without a promise about waiting
#[contract(effects(), no_alloc(runtime))]
pub fn pure_assembly_without_promise(value: u32) -> u32 {
    double(value)
}

/// Runs pure instructions that also use the stack, which excludes no wait either
#[contract(effects(), no_block)]
pub fn pure_assembly_on_stack(value: u64) -> u64 {
    through_stack(value)
}

#[inline(never)]
fn through_stack(mut value: u64) -> u64 {
    // SAFETY: the block restores the stack pointer and touches only its own slot
    unsafe {
        asm!("push {0}", "pop {0}", inout(reg) value, options(pure, nomem));
    }
    value
}

#[inline(never)]
fn double(value: u32) -> u32 {
    let result;
    // SAFETY: the instruction only doubles the register
    unsafe {
        asm!("lea {0:e}, [{1:r} + {1:r}]", out(reg) result, in(reg) value,
            options(pure, nomem, nostack, preserves_flags));
    }
    result
}

/// Voice chosen while the program runs
pub trait Voice {
    /// Returns the next sample
    fn next(&mut self) -> f32;
}

/// Calls a method of an unknown type
#[contract(effects(), no_block)]
pub fn dynamic(voice: &mut dyn Voice) -> f32 {
    voice.next()
}

/// Leaves the method of its parameter to the caller
#[contract(effects(), no_block)]
pub fn generic<V: Voice>(voice: &mut V) -> f32 {
    voice.next()
}

struct Shared<'a>(&'a Mutex<f32>);

impl Voice for Shared<'_> {
    fn next(&mut self) -> f32 {
        self.0.lock().map_or(0.0, |sample| *sample)
    }
}

/// Supplies a voice that takes a lock
#[contract(effects(), no_block)]
pub fn generic_with_lock(sample: &Mutex<f32>) -> f32 {
    generic(&mut Shared(sample))
}

/// Allocator that takes a lock for every request
pub struct Guarded(Mutex<()>);

// SAFETY: every operation goes to the global allocator with the same arguments
unsafe impl Allocator for Guarded {
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        let _guard = self.0.lock();
        Global.allocate(layout)
    }

    unsafe fn deallocate(&self, block: NonNull<u8>, layout: Layout) {
        // SAFETY: the caller hands over a block of this allocator
        unsafe { Global.deallocate(block, layout) }
    }
}

/// Grows a vector whose allocator takes a lock
#[contract(effects(), no_block)]
pub fn guarded_storage(samples: &mut Vec<f32, &Guarded>) {
    samples.push(0.0);
}

thread_local! {
    static HISTORY: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
}

/// Uses a thread-local value that the C library has to destroy later
#[contract(effects(), no_block)]
pub fn thread_local_with_destructor(sample: f32) {
    HISTORY.with_borrow_mut(|history| history.push(sample));
}

/// Wakes one waiting thread
#[contract(effects(), no_block)]
pub fn notify(signal: &Condvar) {
    signal.notify_one();
}

/// Wakes all waiting threads
#[contract(effects(), no_block)]
pub fn notify_all(signal: &Condvar) {
    signal.notify_all();
}

/// Wakes a parked thread
#[contract(effects(), no_copy, steps, no_block)]
pub fn unpark(worker: &Thread) {
    worker.unpark();
}

/// Ends the use of a shared lock, which can wake a writer
#[contract(effects(), no_block)]
pub fn unlock_shared(guard: RwLockReadGuard<'_, u32>) {
    drop(guard);
}
