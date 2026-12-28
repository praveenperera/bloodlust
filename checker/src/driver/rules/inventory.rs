//! Rules for standard library operations and the instrumentation of the meter
use super::{Coverage, Rule, Shortage};
use bloodlust_checker::{graph::UnknownReason, policy::Service};
/// Coverage of an operation on a descriptor that no type assigns to a service
pub(super) const UNKNOWN_DESCRIPTOR: Coverage = Coverage::Missing(UnknownReason::RawFfi);

pub(super) const FS: &[Service] = &[Service::Fs];
pub(super) const NET: &[Service] = &[Service::Net];
pub(super) const STDIO: &[Service] = &[Service::Stdio];
const CLOCK: &[Service] = &[Service::Clock];
pub(super) const ENV: &[Service] = &[Service::Env];
pub(super) const PROCESS: &[Service] = &[Service::Process];
pub(super) const NONE: &[Service] = &[];

pub(super) const fn rule(
    path: &'static str,
    id: &'static str,
    services: &'static [Service],
    may_allocate: bool,
    coverage: Coverage,
) -> Rule {
    Rule {
        path,
        id,
        services,
        may_allocate,
        shortage: Shortage::Derived,
        coverage,
    }
}

const fn complete(
    path: &'static str,
    id: &'static str,
    services: &'static [Service],
    may_allocate: bool,
) -> Rule {
    rule(path, id, services, may_allocate, Coverage::Complete)
}

/// Generic entry point whose type parameters can run caller code, so its body is visited too
const fn partial(path: &'static str, id: &'static str, services: &'static [Service]) -> Rule {
    rule(path, id, services, true, Coverage::Partial)
}

/// Generic network entry point, whose address type can run caller code
const fn address(path: &'static str, id: &'static str) -> Rule {
    rule(path, id, NET, true, Coverage::PartialAddress)
}

/// Entry point of the heap, which hands a failed request back to its caller
const fn requests(path: &'static str, id: &'static str) -> Rule {
    Rule {
        shortage: Shortage::Returned,
        ..complete(path, id, NONE, true)
    }
}

/// Function that never returns because storage ran out
const fn exhausted(path: &'static str) -> Rule {
    Rule {
        shortage: Shortage::Fatal,
        ..inert(path, EXHAUSTION_RULE)
    }
}

/// Allocating container operation, whose element type can run caller code
///
/// When the definition has an allocator parameter, the rule only holds for the heap
const fn allocates(path: &'static str, id: &'static str) -> Rule {
    rule(path, id, NONE, true, Coverage::Partial)
}

/// Operation reviewed to use no service and no heap storage
pub(super) const fn inert(path: &'static str, id: &'static str) -> Rule {
    complete(path, id, NONE, false)
}

/// Operation without a body in the sysroot that is only known to wait
const fn waits(path: &'static str, id: &'static str) -> Rule {
    rule(
        path,
        id,
        NONE,
        false,
        Coverage::Missing(UnknownReason::OpaqueDependency),
    )
}

const fn spawns(path: &'static str, id: &'static str) -> Rule {
    rule(
        path,
        id,
        NONE,
        true,
        Coverage::Missing(UnknownReason::TaskSpawn),
    )
}

pub(super) const RULES: &[Rule] = &[
    // on Linux the fallback reads a fixed 16-byte buffer from a short, stack-backed path
    complete(
        "std::sys::random::linux::hashmap_random_keys",
        "fs::hash-seed",
        FS,
        false,
    ),
    inert("hashbrown::raw::Fallibility::capacity_overflow", PANIC_RULE),
    // the walker narrows this upper bound when the caller proved a fallible request
    exhausted(super::TABLE_ERROR),
    // clock
    complete(
        "std::time::Instant::now",
        "clock::instant-now",
        CLOCK,
        false,
    ),
    complete(
        "std::time::Instant::elapsed",
        "clock::instant-elapsed",
        CLOCK,
        false,
    ),
    complete(
        "std::time::SystemTime::now",
        "clock::system-time-now",
        CLOCK,
        false,
    ),
    complete(
        "std::time::SystemTime::elapsed",
        "clock::system-time-elapsed",
        CLOCK,
        false,
    ),
    // arithmetic on supplied times never reads the clock
    inert(
        "std::time::Instant::duration_since",
        "support::time-arithmetic",
    ),
    inert(
        "std::time::Instant::checked_duration_since",
        "support::time-arithmetic",
    ),
    inert(
        "std::time::Instant::saturating_duration_since",
        "support::time-arithmetic",
    ),
    inert(
        "std::time::Instant::checked_add",
        "support::time-arithmetic",
    ),
    inert(
        "std::time::Instant::checked_sub",
        "support::time-arithmetic",
    ),
    inert(
        "<std::time::Instant as core::ops::arith::Add>::add",
        "support::time-arithmetic",
    ),
    inert(
        "<std::time::Instant as core::ops::arith::Sub>::sub",
        "support::time-arithmetic",
    ),
    inert(
        "std::time::SystemTime::duration_since",
        "support::time-arithmetic",
    ),
    inert(
        "std::time::SystemTime::checked_add",
        "support::time-arithmetic",
    ),
    inert(
        "std::time::SystemTime::checked_sub",
        "support::time-arithmetic",
    ),
    inert(
        "<std::time::SystemTime as core::ops::arith::Add>::add",
        "support::time-arithmetic",
    ),
    inert(
        "<std::time::SystemTime as core::ops::arith::Sub>::sub",
        "support::time-arithmetic",
    ),
    // files, with the path conversion of each generic entry point left to its body
    partial("std::fs::read", "fs::read", FS),
    complete("std::fs::read::inner", "fs::read", FS, true),
    partial("std::fs::read_to_string", "fs::read-to-string", FS),
    complete(
        "std::fs::read_to_string::inner",
        "fs::read-to-string",
        FS,
        true,
    ),
    partial("std::fs::write", "fs::write", FS),
    complete("std::fs::write::inner", "fs::write", FS, true),
    partial("std::fs::File::open", "fs::file-open", FS),
    partial("std::fs::File::create", "fs::file-create", FS),
    partial("std::fs::File::create_new", "fs::file-create", FS),
    partial("std::fs::OpenOptions::open", "fs::open-options-open", FS),
    complete(
        "std::fs::OpenOptions::_open",
        "fs::open-options-open",
        FS,
        true,
    ),
    // directories and metadata
    partial("std::fs::metadata", "fs::metadata", FS),
    partial("std::fs::symlink_metadata", "fs::metadata", FS),
    complete("std::sys::fs::metadata", "fs::metadata", FS, true),
    complete("std::sys::fs::symlink_metadata", "fs::metadata", FS, true),
    complete("std::path::Path::exists", "fs::metadata", FS, true),
    complete("std::path::Path::is_file", "fs::metadata", FS, true),
    complete("std::path::Path::is_dir", "fs::metadata", FS, true),
    partial("std::fs::read_dir", "fs::read-dir", FS),
    complete("std::sys::fs::read_dir", "fs::read-dir", FS, true),
    partial("std::fs::create_dir", "fs::create-dir", FS),
    partial("std::fs::create_dir_all", "fs::create-dir", FS),
    complete("std::fs::DirBuilder::_create", "fs::create-dir", FS, true),
    partial("std::fs::remove_file", "fs::remove", FS),
    partial("std::fs::remove_dir", "fs::remove", FS),
    partial("std::fs::remove_dir_all", "fs::remove", FS),
    complete("std::sys::fs::remove_file", "fs::remove", FS, true),
    complete("std::sys::fs::remove_dir", "fs::remove", FS, true),
    complete("std::sys::fs::remove_dir_all", "fs::remove", FS, true),
    partial("std::fs::rename", "fs::rename", FS),
    complete("std::sys::fs::rename", "fs::rename", FS, true),
    partial("std::fs::copy", "fs::copy", FS),
    complete("std::sys::fs::copy", "fs::copy", FS, true),
    // network
    address("std::net::tcp::TcpStream::connect", "net::tcp-connect"),
    complete(
        "std::net::tcp::TcpStream::connect_timeout",
        "net::tcp-connect",
        &[Service::Net, Service::Clock],
        false,
    ),
    address("std::net::tcp::TcpListener::bind", "net::tcp-bind"),
    complete(
        "std::net::tcp::TcpListener::accept",
        "net::tcp-accept",
        NET,
        false,
    ),
    address("std::net::udp::UdpSocket::bind", "net::udp-bind"),
    address("std::net::udp::UdpSocket::connect", "net::udp-connect"),
    address("std::net::udp::UdpSocket::send_to", "net::udp-send"),
    complete(
        "std::net::udp::UdpSocket::send",
        "net::udp-send",
        NET,
        false,
    ),
    complete(
        "std::net::udp::UdpSocket::recv",
        "net::udp-receive",
        NET,
        false,
    ),
    complete(
        "std::net::udp::UdpSocket::recv_from",
        "net::udp-receive",
        NET,
        false,
    ),
    // standard streams, where the first use allocates the shared buffer
    complete("std::io::stdio::stdin", "stdio::stdin", STDIO, true),
    complete("std::io::stdio::stdout", "stdio::stdout", STDIO, true),
    complete("std::io::stdio::stderr", "stdio::stderr", STDIO, false),
    complete("std::io::stdio::Stdin::lock", "stdio::lock", STDIO, false),
    complete("std::io::stdio::Stdout::lock", "stdio::lock", STDIO, false),
    complete("std::io::stdio::Stderr::lock", "stdio::lock", STDIO, false),
    complete(
        "std::io::stdio::Stdin::read_line",
        "stdio::read-line",
        STDIO,
        true,
    ),
    rule(
        "std::io::stdio::_print",
        "stdio::print",
        STDIO,
        true,
        Coverage::ExceptArguments,
    ),
    rule(
        "std::io::stdio::_eprint",
        "stdio::eprint",
        STDIO,
        true,
        Coverage::ExceptArguments,
    ),
    // environment
    partial("std::env::var", "env::var", ENV),
    complete("std::env::var::inner", "env::var", ENV, true),
    partial("std::env::var_os", "env::var-os", ENV),
    complete("std::sys::env::unix::getenv", "env::var-os", ENV, true),
    complete("std::env::vars", "env::vars", ENV, true),
    complete("std::env::vars_os", "env::vars", ENV, true),
    complete("std::env::args", "env::args", ENV, true),
    complete("std::env::args_os", "env::args", ENV, true),
    complete("std::env::current_dir", "env::current-dir", ENV, true),
    complete("std::env::temp_dir", "env::temp-dir", ENV, true),
    complete("std::env::current_exe", "env::current-exe", ENV, true),
    // processes, where a `pre_exec` closure runs in the child that the service stands for
    complete(
        "std::process::Command::spawn",
        "process::spawn",
        PROCESS,
        true,
    ),
    complete(
        "std::process::Command::output",
        "process::output",
        PROCESS,
        true,
    ),
    complete(
        "std::process::Command::status",
        "process::status",
        PROCESS,
        true,
    ),
    // describing a command only stores strings
    complete(
        "std::sys::process::unix::common::Command::new",
        "process::describe",
        NONE,
        true,
    ),
    complete(
        "std::sys::process::unix::common::Command::arg",
        "process::describe",
        NONE,
        true,
    ),
    // allocator entry points
    requests("alloc::alloc::__rust_alloc", "alloc::global-alloc"),
    requests(
        "alloc::alloc::__rust_alloc_zeroed",
        "alloc::global-alloc-zeroed",
    ),
    requests("alloc::alloc::__rust_realloc", "alloc::global-realloc"),
    requests("alloc::alloc::Global::alloc_impl", "alloc::global-alloc"),
    requests(
        "alloc::alloc::Global::alloc_impl_runtime",
        "alloc::global-alloc",
    ),
    requests("alloc::alloc::Global::grow_impl", "alloc::global-grow"),
    requests(
        "alloc::alloc::Global::grow_impl_runtime",
        "alloc::global-grow",
    ),
    requests("alloc::alloc::Global::shrink_impl", "alloc::global-shrink"),
    requests(
        "alloc::alloc::Global::shrink_impl_runtime",
        "alloc::global-shrink",
    ),
    complete("alloc::boxed::box_new_uninit", "alloc::box-new", NONE, true),
    // `System` gets `GlobalAlloc` from a blanket impl that ends in these functions
    requests("std::alloc::System::alloc_impl", "alloc::system-alloc"),
    requests("std::alloc::System::grow_impl", "alloc::system-grow"),
    requests("std::sys::alloc::unix::alloc", "alloc::system-alloc"),
    requests(
        "std::sys::alloc::unix::alloc_zeroed",
        "alloc::system-alloc-zeroed",
    ),
    requests("std::sys::alloc::unix::realloc", "alloc::system-realloc"),
    // allocating containers
    allocates("alloc::boxed::Box::new", "alloc::box-new"),
    allocates("alloc::vec::Vec::with_capacity", "alloc::vec-with-capacity"),
    allocates("alloc::vec::Vec::push", "alloc::vec-push"),
    allocates("alloc::vec::Vec::reserve", "alloc::vec-reserve"),
    allocates("alloc::vec::Vec::reserve_exact", "alloc::vec-reserve"),
    allocates("alloc::vec::Vec::extend_from_slice", "alloc::vec-extend"),
    allocates("alloc::vec::Vec::resize", "alloc::vec-extend"),
    allocates("alloc::raw_vec::RawVec::grow_one", "alloc::raw-vec-grow"),
    allocates(
        "alloc::raw_vec::RawVecInner::grow_one",
        "alloc::raw-vec-grow",
    ),
    allocates(
        "alloc::raw_vec::RawVecInner::grow_amortized",
        "alloc::raw-vec-grow",
    ),
    allocates(
        "alloc::raw_vec::RawVecInner::grow_exact",
        "alloc::raw-vec-grow",
    ),
    allocates(
        "alloc::raw_vec::RawVecInner::finish_grow",
        "alloc::raw-vec-grow",
    ),
    allocates(
        "alloc::raw_vec::RawVecInner::try_allocate_in",
        "alloc::raw-vec-allocate",
    ),
    // the sysroot omits the body. String delegates to its byte vector
    complete(
        super::super::copies::STRING_CLONE,
        "alloc::string-clone",
        NONE,
        true,
    ),
    allocates("alloc::string::String::push_str", "alloc::string-grow"),
    allocates("alloc::string::String::push", "alloc::string-grow"),
    allocates("alloc::string::String::reserve", "alloc::string-grow"),
    requests(
        "alloc::string::String::try_reserve",
        "alloc::string-try-reserve",
    ),
    allocates(
        "alloc::string::String::with_capacity",
        "alloc::string-with-capacity",
    ),
    allocates("alloc::slice::[]::to_vec", "alloc::slice-to-vec"),
    allocates("alloc::slice::[]::to_vec_in", "alloc::slice-to-vec"),
    rule(
        "alloc::fmt::format",
        "alloc::format",
        NONE,
        true,
        Coverage::ExceptArguments,
    ),
    complete("std::path::Path::_join", "alloc::path-join", NONE, true),
    // the end of every operation that cannot report a missing block
    exhausted("alloc::alloc::handle_alloc_error"),
    exhausted("alloc::alloc::handle_alloc_error::rt_error"),
    exhausted("alloc::alloc::__rust_alloc_error_handler"),
    // also panics when a capacity overflows, which takes the same way out
    exhausted("alloc::raw_vec::handle_error"),
    // returning storage requests nothing
    inert("alloc::alloc::__rust_dealloc", "support::deallocate"),
    inert(
        "alloc::alloc::__rust_no_alloc_shim_is_unstable_v2",
        "support::deallocate",
    ),
    inert("std::sys::alloc::unix::dealloc", "support::deallocate"),
    // work that outlives or leaves the calling thread
    spawns("std::thread::functions::spawn", "task::thread-spawn"),
    spawns("std::thread::builder::Builder::spawn", "task::thread-spawn"),
    spawns(
        "std::thread::builder::Builder::spawn_unchecked",
        "task::thread-spawn",
    ),
    spawns("std::thread::scoped::scope", "task::thread-scope"),
    spawns("std::thread::scoped::Scope::spawn", "task::thread-spawn"),
    spawns(
        "std::thread::builder::Builder::spawn_scoped",
        "task::thread-spawn",
    ),
    // a bare descriptor can belong to any service, only a type in `HANDLES` tells which one
    rule(
        "<std::os::fd::owned::OwnedFd as core::ops::drop::Drop>::drop",
        "support::close-descriptor",
        NONE,
        false,
        UNKNOWN_DESCRIPTOR,
    ),
    // lock transitions touch the lock word and can park the thread, nothing else
    inert(
        "std::sys::sync::mutex::futex::Mutex::lock_contended",
        "support::lock",
    ),
    inert("std::sys::sync::mutex::futex::Mutex::wake", "support::lock"),
    inert(
        "std::panicking::panic_count::is_zero_slow_path",
        "support::lock",
    ),
    // waking changes one word and asks the kernel to wake its waiters. Unlike the wait it returns
    inert("std::sys::sync::futex::unix::futex_wake", "support::wake"),
    inert(
        "std::sys::sync::futex::unix::futex_wake_all",
        "support::wake",
    ),
    inert(
        "std::sys::sync::rwlock::futex::RwLock::wake_writer_or_readers",
        "support::wake",
    ),
    inert(
        "std::sync::poison::condvar::Condvar::notify_one",
        "support::wake",
    ),
    inert(
        "std::sync::poison::condvar::Condvar::notify_all",
        "support::wake",
    ),
    // only the wait of these is reviewed, so services and allocation stay unknown
    waits(
        "std::sys::sync::futex::unix::futex_wait",
        "support::lock-wait",
    ),
    waits(
        "std::sys::sync::rwlock::futex::RwLock::read_contended",
        "support::lock-wait",
    ),
    waits(
        "std::sys::sync::rwlock::futex::RwLock::write_contended",
        "support::lock-wait",
    ),
    waits(
        "std::sys::sync::condvar::futex::Condvar::wait",
        "support::lock-wait",
    ),
    waits(
        "std::sys::sync::condvar::futex::Condvar::wait_timeout",
        "support::lock-wait",
    ),
    waits("std::sync::barrier::Barrier::wait", "support::lock-wait"),
    waits("std::thread::functions::sleep", "task::sleep"),
    waits("std::thread::functions::sleep_ms", "task::sleep"),
    waits("std::thread::functions::sleep_until", "task::sleep"),
    waits("std::thread::functions::park", "task::park"),
    waits("std::thread::functions::park_timeout", "task::park"),
    waits("std::thread::functions::park_timeout_ms", "task::park"),
    waits("std::sys::thread::unix::Thread::join", "task::join"),
    // the error of a failed operation, whose function table only std provides
    inert("core::io::error::Error::kind", "support::error-kind"),
    inert(
        "core::io::error::Error::is_interrupted",
        "support::error-kind",
    ),
    // a custom payload is a boxed `dyn Error`, so its destructor can do anything
    rule(
        "<core::io::error::CustomOwner as core::ops::drop::Drop>::drop",
        "error::custom-payload",
        NONE,
        false,
        Coverage::Missing(UnknownReason::DynamicDispatch),
    ),
    // the pinned x86 build reads processor registers and initializes three atomic words
    inert(
        "std_detect::detect::cache::detect_and_initialize",
        "support::cpu-features",
    ),
    // text and number helpers over their arguments, shipped without MIR
    inert("core::str::count::do_count_chars", "support::text-scan"),
    inert(
        "core::str::count::char_count_general_case",
        "support::text-scan",
    ),
    inert("core::str::pattern::StrSearcher::new", "support::text-scan"),
    inert("core::str::converts::from_utf8", "support::text-scan"),
    inert("core::str::str::from_utf8", "support::text-scan"),
    inert("core::slice::memchr::memchr_aligned", "support::text-scan"),
    inert("core::fmt::num::imp::u8::_fmt", "support::number-text"),
    inert("core::fmt::num::imp::u16::_fmt", "support::number-text"),
    inert("core::fmt::num::imp::u32::_fmt", "support::number-text"),
    inert("core::fmt::num::imp::u64::_fmt", "support::number-text"),
    inert("core::fmt::num::imp::usize::_fmt", "support::number-text"),
    inert(
        "core::slice::sort::stable::drift::sqrt_approx",
        "support::integer-arithmetic",
    ),
    // construction of formatting arguments
    format_argument("core::fmt::rt::Argument::new_display"),
    format_argument("core::fmt::rt::Argument::new_debug"),
    format_argument("core::fmt::rt::Argument::new_octal"),
    format_argument("core::fmt::rt::Argument::new_lower_hex"),
    format_argument("core::fmt::rt::Argument::new_upper_hex"),
    format_argument("core::fmt::rt::Argument::new_pointer"),
    format_argument("core::fmt::rt::Argument::new_binary"),
    format_argument("core::fmt::rt::Argument::new_lower_exp"),
    format_argument("core::fmt::rt::Argument::new_upper_exp"),
    // formatting into a caller-supplied `dyn Write`
    rule(
        "core::fmt::write",
        "format::dynamic-sink",
        NONE,
        false,
        Coverage::Missing(UnknownReason::DynamicDispatch),
    ),
    // panic entry points of std, those of core and alloc match by signature
    inert("std::panicking::begin_panic", PANIC_RULE),
    inert("std::process::exit", EXIT_RULE),
    inert("std::process::abort", EXIT_RULE),
];

pub(super) const PANIC_RULE: &str = "support::panic-machinery";
pub(super) const EXHAUSTION_RULE: &str = "support::storage-exhaustion";
pub(super) const EXIT_RULE: &str = "support::process-termination";
pub(super) const INTRINSIC_RULE: &str = "support::memory-intrinsic";
const FORMAT_RULE: &str = "format::argument";

const fn format_argument(path: &'static str) -> Rule {
    rule(path, FORMAT_RULE, NONE, false, Coverage::FormatArgument)
}

/// Instrumentation of the runtime package
pub(super) const RUNTIME_RULES: &[Rule] = &[
    inert("bloodlust::meter::enter_budget", "meter::enter-budget"),
    inert(
        "<bloodlust::meter::BudgetGuard as core::ops::drop::Drop>::drop",
        "meter::budget-guard-drop",
    ),
];

/// Owners of an operating system resource and the service behind their reads, writes and drops
pub(super) const HANDLES: &[(&str, Service)] = &[
    ("std::fs::ReadDir", Service::Fs),
    ("std::fs::DirEntry", Service::Fs),
    ("std::fs::File", Service::Fs),
    ("std::fs::Dir", Service::Fs),
    ("std::net::tcp::TcpStream", Service::Net),
    ("std::net::tcp::TcpListener", Service::Net),
    ("std::net::udp::UdpSocket", Service::Net),
    ("std::os::unix::net::stream::UnixStream", Service::Net),
    ("std::os::unix::net::listener::UnixListener", Service::Net),
    ("std::os::unix::net::datagram::UnixDatagram", Service::Net),
    ("std::io::stdio::Stdin", Service::Stdio),
    ("std::io::stdio::StdinLock", Service::Stdio),
    ("std::io::stdio::Stdout", Service::Stdio),
    ("std::io::stdio::StdoutLock", Service::Stdio),
    ("std::io::stdio::Stderr", Service::Stdio),
    ("std::io::stdio::StderrLock", Service::Stdio),
    ("std::process::ChildStdin", Service::Process),
    ("std::process::ChildStdout", Service::Process),
    ("std::process::ChildStderr", Service::Process),
    ("std::process::Child", Service::Process),
];

/// Trait whose bound makes a type parameter supply storage
pub(super) const ALLOCATOR: &str = "core::alloc::Allocator";

/// Allocators whose storage is the heap
pub(super) const HEAPS: &[&str] = &["alloc::alloc::Global", "std::alloc::System"];

/// Stream methods that only move bytes between a handle and memory, and whether they can allocate
pub(super) const STREAM_METHODS: &[(&str, bool, Coverage)] = &[
    (
        "std::os::unix::fs::FileExt::read_exact_at",
        false,
        Coverage::Complete,
    ),
    (
        "std::os::unix::fs::FileExt::read_buf_exact_at",
        false,
        Coverage::Complete,
    ),
    (
        "std::os::unix::fs::FileExt::write_all_at",
        false,
        Coverage::Complete,
    ),
    (
        "std::io::stdio::IsTerminal::is_terminal",
        false,
        Coverage::Complete,
    ),
    (
        "alloc::io::read::Read::read_buf_exact",
        false,
        Coverage::Complete,
    ),
    (
        "core::io::write::Write::write_all_vectored",
        false,
        Coverage::Complete,
    ),
    (
        "alloc::io::buf_read::BufRead::skip_until",
        false,
        Coverage::Complete,
    ),
    ("core::io::seek::Seek::rewind", false, Coverage::Complete),
    (
        "core::io::seek::Seek::stream_len",
        false,
        Coverage::Complete,
    ),
    (
        "core::io::seek::Seek::stream_position",
        false,
        Coverage::Complete,
    ),
    (
        "core::io::seek::Seek::seek_relative",
        false,
        Coverage::Complete,
    ),
    ("alloc::io::read::Read::read", false, Coverage::Complete),
    (
        "alloc::io::read::Read::read_vectored",
        false,
        Coverage::Complete,
    ),
    ("alloc::io::read::Read::read_buf", false, Coverage::Complete),
    (
        "alloc::io::read::Read::read_exact",
        false,
        Coverage::Complete,
    ),
    (
        "alloc::io::read::Read::read_to_end",
        true,
        Coverage::Complete,
    ),
    (
        "alloc::io::read::Read::read_to_string",
        true,
        Coverage::Complete,
    ),
    (
        "alloc::io::buf_read::BufRead::fill_buf",
        false,
        Coverage::Complete,
    ),
    (
        "alloc::io::buf_read::BufRead::consume",
        false,
        Coverage::Complete,
    ),
    (
        "alloc::io::buf_read::BufRead::read_until",
        true,
        Coverage::Complete,
    ),
    (
        "alloc::io::buf_read::BufRead::read_line",
        true,
        Coverage::Complete,
    ),
    ("core::io::write::Write::write", false, Coverage::Complete),
    (
        "core::io::write::Write::write_vectored",
        false,
        Coverage::Complete,
    ),
    (
        "core::io::write::Write::write_all",
        false,
        Coverage::Complete,
    ),
    (
        "core::io::write::Write::write_fmt",
        false,
        Coverage::ExceptArguments,
    ),
    ("core::io::write::Write::flush", false, Coverage::Complete),
    ("core::io::seek::Seek::seek", false, Coverage::Complete),
];

/// Conversions that turn any descriptor into a handle, whatever it was opened as
pub(super) const ADOPTIONS: [&str; 2] = [
    "core::convert::From::from",
    "std::os::fd::raw::FromRawFd::from_raw_fd",
];

/// Formatting into a `String`, which can only grow it
pub(super) const STRING_WRITE: &str = "core::fmt::Write::write_fmt";
