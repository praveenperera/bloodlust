//! Reviewed classification of operations in the pinned standard library and the bloodlust runtime
//!
//! A rule names one definition by its crate and definition path. The crate must be `core`, `alloc`
//! or `std` loaded from the compiler's own sysroot, or the package that the wrapper stamped as the
//! runtime. A user function, module or crate with the same name never matches

use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
};

use bloodlust_checker::{
    graph::{UnknownDimension, UnknownReason},
    policy::{RuleId, Service, ServiceSet},
    report::Assumption,
};
use rustc_attr_ir::lang_items::LangItem;
use rustc_hir::def::DefKind;
use rustc_hir_id::definitions::DefPathData;
use rustc_middle::ty::{self, CallerBoundsIterator, Instance, InstanceKind, ShimKind, Ty, TyCtxt};
use rustc_span::def_id::{CrateNum, DefId, LOCAL_CRATE};

use super::{marker::stamped_package, wrapper::RUNTIME_PACKAGE};

/// How much of an operation a rule accounts for
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    /// Everything, for services and allocation, so the body is not visited
    Complete,
    /// Everything except the formatting callbacks inside the last argument, a `fmt::Arguments`
    ExceptArguments,
    /// Only the stated facts, so the body is visited as well
    Partial,
    /// Everything when the address type belongs to the standard library, otherwise like `Partial`
    PartialAddress,
    /// Only the stated facts, and the visited body can start lazy thread-local initialization
    PartialThreadLocal,
    /// Stores the formatting function of its type parameter, which a sink calls later
    FormatArgument,
    /// Only the stated facts, and the body is not visited for this reason
    Missing(UnknownReason),
}

/// What happens when an operation finds no storage left
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shortage {
    /// A visited body shows it, and unvisited library code that allocates is taken to give up
    Derived,
    /// The caller gets the failure
    Returned,
    /// The operation is the allocation error handler, or always ends in it
    Fatal,
}

/// Classification of one definition
///
/// `may_allocate` always means the heap. It never holds for a definition with an allocator of its
/// own choice, see [`RuleBook::storage_of`]
#[derive(Debug, Clone, Copy)]
struct Rule {
    path: &'static str,
    id: &'static str,
    services: &'static [Service],
    may_allocate: bool,
    shortage: Shortage,
    coverage: Coverage,
}

/// Rule that applies to an instance
#[derive(Debug, Clone)]
pub struct RuleMatch {
    /// Identity of the rule
    pub id: RuleId,
    /// Operation as shown to a user
    pub operation: String,
    /// Services that the operation can use
    pub services: ServiceSet,
    /// Whether the operation can request heap storage
    pub may_allocate: bool,
    /// Whether the operation can end in the allocation error handler
    pub may_exhaust: bool,
    /// What the rule accounts for
    pub coverage: Coverage,
    /// Boundaries that the rule relies on
    pub assumptions: &'static [Assumption],
}

/// Who supplies the storage that an operation can ask for
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Storage {
    /// The operation has no allocator parameter, so its rule holds for every use
    Fixed,
    /// Every allocator parameter is `Global` or `System` itself
    Heap,
    /// At least one allocator is any other type, whose own code decides
    Other,
}

/// Dimension of a missing fact, which nothing narrows in the first inventory
pub const UNKNOWN_DIMENSION: UnknownDimension = UnknownDimension::Both;

/// Coverage of an operation on a descriptor that no type assigns to a service
const UNKNOWN_DESCRIPTOR: Coverage = Coverage::Missing(UnknownReason::RawFfi);

const FS: &[Service] = &[Service::Fs];
const NET: &[Service] = &[Service::Net];
const STDIO: &[Service] = &[Service::Stdio];
const CLOCK: &[Service] = &[Service::Clock];
const ENV: &[Service] = &[Service::Env];
const PROCESS: &[Service] = &[Service::Process];
const NONE: &[Service] = &[];

const fn rule(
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
const fn inert(path: &'static str, id: &'static str) -> Rule {
    complete(path, id, NONE, false)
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

const RULES: &[Rule] = &[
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
        NET,
        true,
    ),
    address("std::net::tcp::TcpListener::bind", "net::tcp-bind"),
    complete(
        "std::net::tcp::TcpListener::accept",
        "net::tcp-accept",
        NET,
        true,
    ),
    address("std::net::udp::UdpSocket::bind", "net::udp-bind"),
    address("std::net::udp::UdpSocket::connect", "net::udp-connect"),
    address("std::net::udp::UdpSocket::send_to", "net::udp-send"),
    complete("std::net::udp::UdpSocket::send", "net::udp-send", NET, true),
    complete(
        "std::net::udp::UdpSocket::recv",
        "net::udp-receive",
        NET,
        true,
    ),
    complete(
        "std::net::udp::UdpSocket::recv_from",
        "net::udp-receive",
        NET,
        true,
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
    allocates("alloc::string::String::push_str", "alloc::string-grow"),
    allocates("alloc::string::String::push", "alloc::string-grow"),
    allocates("alloc::string::String::reserve", "alloc::string-grow"),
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
    // thread locals, whose initializer sits behind a function pointer
    rule(
        "std::thread::local::LocalKey::with",
        "tls::local-key",
        NONE,
        false,
        Coverage::PartialThreadLocal,
    ),
    rule(
        "std::thread::local::LocalKey::try_with",
        "tls::local-key",
        NONE,
        false,
        Coverage::PartialThreadLocal,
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

const PANIC_RULE: &str = "support::panic-machinery";
const EXHAUSTION_RULE: &str = "support::storage-exhaustion";
const EXIT_RULE: &str = "support::process-termination";
const INTRINSIC_RULE: &str = "support::memory-intrinsic";
const FORMAT_RULE: &str = "format::argument";

const fn format_argument(path: &'static str) -> Rule {
    rule(path, FORMAT_RULE, NONE, false, Coverage::FormatArgument)
}

/// Instrumentation of the runtime package
const RUNTIME_RULES: &[Rule] = &[
    inert("bloodlust::meter::enter_budget", "meter::enter-budget"),
    inert(
        "<bloodlust::meter::BudgetGuard as core::ops::drop::Drop>::drop",
        "meter::budget-guard-drop",
    ),
];

/// Owners of an operating system resource and the service behind their reads, writes and drops
const HANDLES: &[(&str, Service)] = &[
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
const ALLOCATOR: &str = "core::alloc::Allocator";

/// Allocators whose storage is the heap
const HEAPS: &[&str] = &["alloc::alloc::Global", "std::alloc::System"];

/// Stream methods that only move bytes between a handle and memory, and whether they can allocate
const STREAM_METHODS: &[(&str, bool, Coverage)] = &[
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
const ADOPTIONS: [&str; 2] = [
    "core::convert::From::from",
    "std::os::fd::raw::FromRawFd::from_raw_fd",
];

/// Formatting into a `String`, which can only grow it
const STRING_WRITE: &str = "core::fmt::Write::write_fmt";

/// Intrinsics that only compute or touch memory their caller already owns
///
/// Everything else is unknown, in particular those that call back, start work on another device,
/// trap into a debugger or read variadic arguments
const INTRINSICS: &[&str] = &[
    "add_with_overflow",
    "aggregate_raw_ptr",
    "align_of",
    "align_of_val",
    "arith_offset",
    "assert_inhabited",
    "assert_mem_uninitialized_valid",
    "assert_zero_valid",
    "assume",
    "atomic_and",
    "atomic_cxchg",
    "atomic_cxchgweak",
    "atomic_fence",
    "atomic_load",
    "atomic_max",
    "atomic_min",
    "atomic_nand",
    "atomic_or",
    "atomic_singlethreadfence",
    "atomic_store",
    "atomic_umax",
    "atomic_umin",
    "atomic_xadd",
    "atomic_xchg",
    "atomic_xor",
    "atomic_xsub",
    "bitreverse",
    "black_box",
    "bswap",
    "caller_location",
    "carrying_mul_add",
    "carryless_mul",
    "ceil",
    "cold_path",
    "compare_bytes",
    "copy",
    "copy_nonoverlapping",
    "copysignf128",
    "copysignf16",
    "copysignf32",
    "copysignf64",
    "cos",
    "ctlz",
    "ctlz_nonzero",
    "ctpop",
    "cttz",
    "cttz_nonzero",
    "discriminant_value",
    "disjoint_bitor",
    "exact_div",
    "exp",
    "exp2",
    "fabs",
    "fadd_algebraic",
    "fadd_fast",
    "fdiv_algebraic",
    "fdiv_fast",
    "field_offset",
    "float_to_int_unchecked",
    "floor",
    "fma",
    "fmul_algebraic",
    "fmul_fast",
    "fmuladd",
    "forget",
    "frem_algebraic",
    "frem_fast",
    "fsub_algebraic",
    "fsub_fast",
    "integer_max",
    "integer_min",
    "is_val_statically_known",
    "likely",
    "log",
    "log10",
    "log2",
    "maximum_number_nsz_f128",
    "maximum_number_nsz_f16",
    "maximum_number_nsz_f32",
    "maximum_number_nsz_f64",
    "maximumf128",
    "maximumf16",
    "maximumf32",
    "maximumf64",
    "minimum_number_nsz_f128",
    "minimum_number_nsz_f16",
    "minimum_number_nsz_f32",
    "minimum_number_nsz_f64",
    "minimumf128",
    "minimumf16",
    "minimumf32",
    "minimumf64",
    "mul_with_overflow",
    "needs_drop",
    "nontemporal_store",
    "offset",
    "offset_of",
    "overflow_checks",
    "powf",
    "powi",
    "prefetch_read_data",
    "prefetch_read_instruction",
    "prefetch_write_data",
    "prefetch_write_instruction",
    "ptr_guaranteed_cmp",
    "ptr_mask",
    "ptr_metadata",
    "ptr_offset_from",
    "ptr_offset_from_unsigned",
    "raw_eq",
    "read_via_copy",
    "rotate_left",
    "rotate_right",
    "round",
    "round_ties_even",
    "saturating_add",
    "saturating_sub",
    "select_unpredictable",
    "simd_add",
    "simd_and",
    "simd_arith_offset",
    "simd_as",
    "simd_bitmask",
    "simd_bitreverse",
    "simd_bswap",
    "simd_carryless_mul",
    "simd_cast",
    "simd_cast_ptr",
    "simd_ceil",
    "simd_ctlz",
    "simd_ctpop",
    "simd_cttz",
    "simd_div",
    "simd_eq",
    "simd_expose_provenance",
    "simd_extract",
    "simd_extract_dyn",
    "simd_fabs",
    "simd_fcos",
    "simd_fexp",
    "simd_fexp2",
    "simd_flog",
    "simd_flog10",
    "simd_flog2",
    "simd_floor",
    "simd_fma",
    "simd_fsin",
    "simd_fsqrt",
    "simd_funnel_shl",
    "simd_funnel_shr",
    "simd_gather",
    "simd_ge",
    "simd_gt",
    "simd_insert",
    "simd_insert_dyn",
    "simd_le",
    "simd_lt",
    "simd_masked_load",
    "simd_masked_store",
    "simd_maximum_number_nsz",
    "simd_minimum_number_nsz",
    "simd_mul",
    "simd_ne",
    "simd_neg",
    "simd_or",
    "simd_reduce_add_ordered",
    "simd_reduce_add_unordered",
    "simd_reduce_all",
    "simd_reduce_and",
    "simd_reduce_any",
    "simd_reduce_max",
    "simd_reduce_min",
    "simd_reduce_mul_ordered",
    "simd_reduce_mul_unordered",
    "simd_reduce_or",
    "simd_reduce_xor",
    "simd_relaxed_fma",
    "simd_rem",
    "simd_round",
    "simd_round_ties_even",
    "simd_saturating_add",
    "simd_saturating_sub",
    "simd_scatter",
    "simd_select",
    "simd_select_bitmask",
    "simd_shl",
    "simd_shr",
    "simd_shuffle",
    "simd_splat",
    "simd_sub",
    "simd_trunc",
    "simd_with_exposed_provenance",
    "simd_xor",
    "sin",
    "size_of",
    "size_of_val",
    "slice_get_unchecked",
    "sqrt",
    "sub_with_overflow",
    "three_way_compare",
    "transmute",
    "transmute_unchecked",
    "trunc",
    "type_id",
    "type_id_eq",
    "type_name",
    "typed_swap_nonoverlapping",
    "ub_checks",
    "unaligned_volatile_load",
    "unaligned_volatile_store",
    "unchecked_add",
    "unchecked_div",
    "unchecked_funnel_shl",
    "unchecked_funnel_shr",
    "unchecked_mul",
    "unchecked_rem",
    "unchecked_shl",
    "unchecked_shr",
    "unchecked_sub",
    "unlikely",
    "unreachable",
    "variant_count",
    "volatile_copy_memory",
    "volatile_copy_nonoverlapping_memory",
    "volatile_load",
    "volatile_set_memory",
    "volatile_store",
    "vtable_align",
    "vtable_size",
    "wrapping_add",
    "wrapping_mul",
    "wrapping_sub",
    "write_bytes",
    "write_via_move",
];

/// Rules, bound to the crates of one compilation
pub struct RuleBook<'tcx> {
    tcx: TyCtxt<'tcx>,
    standard: HashMap<&'static str, &'static Rule>,
    runtime: HashMap<&'static str, &'static Rule>,
    origins: RefCell<HashMap<CrateNum, Origin>>,
    sysroot: OnceCell<Option<std::path::PathBuf>>,
}

/// Verified provenance of a crate
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// `core`, `alloc` or `std` from the sysroot of this compiler
    Standard,
    /// Library compiled from the package named `bloodlust`
    Runtime,
    /// Everything else, analyzed without any exemption
    Other,
}

impl<'tcx> RuleBook<'tcx> {
    /// Binds the inventory to one compilation
    pub fn new(tcx: TyCtxt<'tcx>) -> Self {
        let index = |rules: &'static [Rule]| rules.iter().map(|rule| (rule.path, rule)).collect();

        Self {
            tcx,
            standard: index(RULES),
            runtime: index(RUNTIME_RULES),
            origins: RefCell::default(),
            sysroot: OnceCell::new(),
        }
    }

    /// Returns the rule of an instance, looking at its definition and receiver
    pub fn find(&self, instance: Instance<'tcx>) -> Option<RuleMatch> {
        match instance.def {
            InstanceKind::Item(def_id) => self.find_item(def_id, instance),
            InstanceKind::Intrinsic(def_id) => self.find_intrinsic(def_id),
            InstanceKind::Shim(ShimKind::DropGlue(_, Some(ty))) => self.find_drop(ty),
            InstanceKind::LlvmIntrinsic(_) | InstanceKind::Virtual(..) | InstanceKind::Shim(_) => {
                None
            }
        }
    }

    /// Returns whether an instance builds formatting arguments from visible parts
    pub fn builds_arguments(&self, def_id: DefId) -> bool {
        self.origin(def_id.krate) == Origin::Standard
            && matches!(
                self.definition_key(def_id).as_str(),
                "core::fmt::Arguments::new"
                    | "core::fmt::Arguments::from_str"
                    | "core::fmt::Arguments::from_str_nonconst"
            )
    }

    fn find_item(&self, def_id: DefId, instance: Instance<'tcx>) -> Option<RuleMatch> {
        match self.origin(def_id.krate) {
            Origin::Standard => {}
            Origin::Runtime => {
                let key = self.definition_key(def_id);
                let rule = self.runtime.get(key.as_str())?;
                return Some(matched(rule, key, &[Assumption::MeterInstrumentation]));
            }
            Origin::Other => return None,
        }

        let key = self.definition_key(def_id);
        if let Some(rule) = self.standard.get(key.as_str()) {
            // the code of any other allocator says what it does, so nothing is stated for it
            if self.storage_of(def_id, instance) == Storage::Other {
                return None;
            }
            let parameter = instance.args.types().next();
            let is_complete = match rule.coverage {
                Coverage::FormatArgument => self.is_builtin_format(parameter?),
                Coverage::PartialAddress => self.is_standard_address(parameter?),
                _ => false,
            };
            let coverage = if is_complete {
                Coverage::Complete
            } else {
                rule.coverage
            };
            let rule = &Rule { coverage, ..**rule };
            let assumptions: &[Assumption] = match rule.id {
                PANIC_RULE => &[Assumption::PanicMachinery],
                EXIT_RULE => &[Assumption::ProcessTermination],
                EXHAUSTION_RULE => &[Assumption::PanicMachinery, Assumption::ProcessTermination],
                id if id.starts_with("alloc::") || id == "support::deallocate" => {
                    &[Assumption::AllocatorInternals]
                }
                _ => &[],
            };
            return Some(matched(rule, key, assumptions));
        }

        self.find_adoption(def_id)
            .or_else(|| self.find_stream(def_id, instance))
            .or_else(|| self.find_panic(def_id, key))
    }

    /// Finds out who supplies the storage of an operation, from the bounds of its definition
    ///
    /// A rule cannot leave this out, because no entry of the inventory says it
    fn storage_of(&self, def_id: DefId, instance: Instance<'tcx>) -> Storage {
        let mut allocators = self
            .allocator_parameters(def_id)
            .map(|index| instance.args.type_at(index))
            .peekable();

        if allocators.peek().is_none() {
            Storage::Fixed
        } else if allocators.all(|allocator| self.is_heap(allocator)) {
            Storage::Heap
        } else {
            Storage::Other
        }
    }

    /// Lists the type parameters of a definition and its parents that are bound by `Allocator`
    fn allocator_parameters(&self, def_id: DefId) -> impl Iterator<Item = usize> {
        self.tcx
            .param_env(def_id)
            .caller_bounds()
            .all_clauses(self.tcx)
            .iter()
            .filter_map(|bound| {
                let bound = bound.as_trait_clause()?.skip_binder();
                let ty::Param(parameter) = bound.self_ty().kind() else {
                    return None;
                };
                self.is_definition(bound.def_id(), ALLOCATOR)
                    .then_some(parameter.index as usize)
            })
    }

    /// Returns whether an allocator is one of the two that stand for the heap
    ///
    /// A reference to one is not, because the walk reaches the heap through it anyway
    fn is_heap(&self, ty: Ty<'tcx>) -> bool {
        ty.ty_adt_def()
            .is_some_and(|adt| HEAPS.iter().any(|heap| self.is_definition(adt.did(), heap)))
    }

    /// Returns whether a definition of the standard library has a path
    fn is_definition(&self, def_id: DefId, path: &str) -> bool {
        self.origin(def_id.krate) == Origin::Standard && self.definition_key(def_id) == path
    }

    /// On the pinned library, a slice traversal and its maps can invoke the stored
    /// mappers through `next`, folds or unchecked access. With primitive items they
    /// have no further user operations except those the recipient supplies itself
    pub fn slice_traversal(
        &self,
        env: ty::TypingEnv<'tcx>,
        mut reference: ty::TraitRef<'tcx>,
    ) -> bool {
        let tcx = self.tcx;
        if !tcx.is_lang_item(reference.def_id, LangItem::Iterator) {
            return false;
        }
        let Some(item) = tcx.get_diagnostic_item(rustc_span::sym::IteratorItem) else {
            return false;
        };
        loop {
            let ty::Adt(adt, args) = *reference.self_ty().kind() else {
                return false;
            };
            let projection =
                Ty::new_projection_from_args(tcx, ty::IsRigid::No, item, reference.args);
            let Ok(output) =
                tcx.try_normalize_erasing_regions(env, ty::Unnormalized::new_wip(projection))
            else {
                return false;
            };
            if !output.peel_refs().is_primitive() {
                return false;
            }
            if !self.is_definition(adt.did(), "core::iter::adapters::map::Map") {
                return self.is_definition(adt.did(), "core::slice::iter::Iter")
                    || self.is_definition(adt.did(), "core::slice::iter::IterMut");
            }
            reference = ty::TraitRef::new(tcx, reference.def_id, [args.type_at(0)]);
        }
    }

    /// Matches the conversion of a bare descriptor into a handle
    ///
    /// The type of the new handle would otherwise state a service that the descriptor never had
    fn find_adoption(&self, def_id: DefId) -> Option<RuleMatch> {
        let tcx = self.tcx;
        let impl_id = tcx.trait_impl_of_assoc(def_id)?;
        let handle = tcx.type_of(impl_id).skip_binder();
        self.handle_service(handle)?;
        let method = self.definition_key(tcx.trait_item_of(def_id)?);
        if !ADOPTIONS.contains(&method.as_str()) {
            return None;
        }
        let rule = rule(
            "",
            "support::adopt-descriptor",
            NONE,
            false,
            UNKNOWN_DESCRIPTOR,
        );
        let operation = format!("<{} as {method}>", self.type_key(handle));

        Some(matched(&rule, operation, &[]))
    }

    /// Matches a stream method by its trait definition and receiver type
    fn find_stream(&self, def_id: DefId, instance: Instance<'tcx>) -> Option<RuleMatch> {
        let tcx = self.tcx;
        let (method, receiver) = match tcx.trait_impl_of_assoc(def_id) {
            Some(impl_id) => (
                tcx.trait_item_of(def_id)?,
                tcx.type_of(impl_id).skip_binder(),
            ),
            None => {
                tcx.trait_of_assoc(def_id)?;
                (def_id, instance.args.types().next()?)
            }
        };
        if self.origin(method.krate) != Origin::Standard {
            return None;
        }
        let method = self.definition_key(method);
        if method == STRING_WRITE && self.is_string(receiver.peel_refs()) {
            let rule = rule(
                "",
                "alloc::string-format",
                NONE,
                true,
                Coverage::ExceptArguments,
            );
            let operation = format!("<alloc::string::String as {STRING_WRITE}>");
            return Some(matched(&rule, operation, &[Assumption::AllocatorInternals]));
        }
        let (name, may_allocate, coverage) =
            STREAM_METHODS.iter().find(|(name, ..)| *name == method)?;
        let service = self.handle_service(receiver.peel_refs())?;
        let operation = format!("<{} as {name}>", self.type_key(receiver.peel_refs()),);

        Some(RuleMatch {
            id: rule_id(match service {
                Service::Fs => "fs::handle-io",
                Service::Net => "net::handle-io",
                Service::Stdio => "stdio::handle-io",
                _ => "process::pipe-io",
            }),
            operation,
            services: ServiceSet::from_iter([service]),
            may_allocate: *may_allocate,
            may_exhaust: *may_allocate,
            coverage: *coverage,
            assumptions: &[],
        })
    }

    /// Matches the panic and abort functions of `core` and `alloc` by their declared `!` result
    ///
    /// Neither crate can reach the host. Every diverging definition at this pin was listed and
    /// ends in the panic entry point, an abort or undefined behavior. A generic one owns or formats
    /// a caller's value, so its body is visited and leads to a function that this rule covers
    fn find_panic(&self, def_id: DefId, key: String) -> Option<RuleMatch> {
        let tcx = self.tcx;
        let is_low_level = matches!(tcx.crate_name(def_id.krate).as_str(), "core" | "alloc");
        if !is_low_level || !matches!(tcx.def_kind(def_id), DefKind::Fn | DefKind::AssocFn) {
            return None;
        }
        if tcx.generics_of(def_id).requires_monomorphization(tcx) {
            return None;
        }
        let output = tcx.fn_sig(def_id).skip_binder().output().skip_binder();

        output
            .is_never()
            .then(|| matched(&inert("", PANIC_RULE), key, &[Assumption::PanicMachinery]))
    }

    fn find_intrinsic(&self, def_id: DefId) -> Option<RuleMatch> {
        // an unstable crate can declare its own, with any fallback body
        if self.origin(def_id.krate) != Origin::Standard {
            return None;
        }
        let name = self.tcx.intrinsic(def_id)?.name;
        let operation = format!("core::intrinsics::{name}");
        if name.as_str() == "abort_immediate" {
            let assumptions = &[Assumption::ProcessTermination];
            return Some(matched(&inert("", EXIT_RULE), operation, assumptions));
        }

        INTRINSICS
            .contains(&name.as_str())
            .then(|| matched(&inert("", INTRINSIC_RULE), operation, &[]))
    }

    /// States the service of closing a handle
    ///
    /// The rule is complete, because a handle owns nothing but descriptors or lock guards of its
    /// service. Its fields must not be visited, since a bare descriptor no longer has one
    fn find_drop(&self, ty: Ty<'tcx>) -> Option<RuleMatch> {
        let service = self.handle_service(ty)?;

        Some(RuleMatch {
            id: rule_id(match service {
                Service::Fs => "fs::handle-drop",
                Service::Net => "net::handle-drop",
                Service::Stdio => "stdio::handle-drop",
                _ => "process::pipe-drop",
            }),
            operation: format!("drop of {}", self.type_key(ty)),
            services: ServiceSet::from_iter([service]),
            may_allocate: false,
            may_exhaust: false,
            coverage: Coverage::Complete,
            assumptions: &[],
        })
    }

    fn is_string(&self, ty: Ty<'tcx>) -> bool {
        ty.ty_adt_def()
            .is_some_and(|adt| self.tcx.is_lang_item(adt.did(), LangItem::String))
    }

    /// Returns whether formatting a type runs only code of `core` and `alloc`
    fn is_builtin_format(&self, ty: Ty<'tcx>) -> bool {
        let ty = ty.peel_refs();

        ty.is_primitive() || ty.is_str() || self.is_string(ty)
    }

    /// Returns whether resolving an address runs only code of the standard library
    fn is_standard_address(&self, ty: Ty<'tcx>) -> bool {
        match ty.peel_refs().kind() {
            ty::Str => true,
            ty::Tuple(parts) => parts
                .iter()
                .all(|part| part.is_primitive() || self.is_standard_address(part)),
            ty::Slice(address) => self.is_standard_address(*address),
            ty::Adt(adt, _) => {
                self.is_string(ty.peel_refs())
                    || (self.origin(adt.did().krate) == Origin::Standard
                        && matches!(
                            self.definition_key(adt.did()).as_str(),
                            "core::net::socket_addr::SocketAddr"
                                | "core::net::socket_addr::SocketAddrV4"
                                | "core::net::socket_addr::SocketAddrV6"
                                | "core::net::ip_addr::IpAddr"
                                | "core::net::ip_addr::Ipv4Addr"
                                | "core::net::ip_addr::Ipv6Addr"
                        ))
            }
            _ => false,
        }
    }

    fn handle_service(&self, ty: Ty<'tcx>) -> Option<Service> {
        let adt = ty.ty_adt_def()?;
        if self.origin(adt.did().krate) != Origin::Standard {
            return None;
        }
        let key = self.definition_key(adt.did());

        HANDLES
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, service)| *service)
    }

    /// Returns where a crate was loaded from, never judging by its name alone
    fn origin(&self, krate: CrateNum) -> Origin {
        if let Some(origin) = self.origins.borrow().get(&krate) {
            return *origin;
        }
        let origin = self.trace_origin(krate);
        self.origins.borrow_mut().insert(krate, origin);

        origin
    }

    fn trace_origin(&self, krate: CrateNum) -> Origin {
        let tcx = self.tcx;
        let name = tcx.crate_name(krate);
        if name.as_str() == RUNTIME_PACKAGE {
            let package = stamped_package(tcx, krate.as_def_id());
            return match package.as_deref() {
                Some(RUNTIME_PACKAGE) => Origin::Runtime,
                _ => Origin::Other,
            };
        }
        if krate == LOCAL_CRATE || !matches!(name.as_str(), "core" | "alloc" | "std") {
            return Origin::Other;
        }

        let sysroot = self
            .sysroot
            .get_or_init(|| tcx.sess.opts.sysroot.path().join("lib").canonicalize().ok());
        let mut files = tcx.used_crate_source(krate).paths().peekable();
        let is_ours = files.peek().is_some()
            && files.all(|file| match (sysroot, file.canonicalize()) {
                (Some(sysroot), Ok(file)) => file.starts_with(sysroot),
                _ => false,
            });

        if is_ours {
            Origin::Standard
        } else {
            Origin::Other
        }
    }

    /// Spells out a definition path, naming an impl by its receiver and trait
    pub fn definition_key(&self, def_id: DefId) -> String {
        let tcx = self.tcx;
        let Some(parent) = tcx.opt_parent(def_id) else {
            return tcx.crate_name(def_id.krate).to_string();
        };
        let data = tcx.def_key(def_id).disambiguated_data;
        match data.data {
            DefPathData::Impl => {
                let receiver = self.type_key(tcx.type_of(def_id).skip_binder());
                match tcx.impl_opt_trait_ref(def_id) {
                    Some(implemented) => {
                        let implemented = implemented.skip_binder().def_id;
                        format!("<{receiver} as {}>", self.definition_key(implemented))
                    }
                    // a primitive has no path, so its impl keeps the module it is written in
                    None if receiver.contains("::") => receiver,
                    None => format!("{}::{receiver}", self.definition_key(parent)),
                }
            }
            DefPathData::ForeignMod => self.definition_key(parent),
            name => {
                let name = match name.get_opt_name() {
                    Some(name) => name.to_string(),
                    None => format!("{{{}}}", data.disambiguator),
                };
                format!("{}::{name}", self.definition_key(parent))
            }
        }
    }

    fn type_key(&self, ty: Ty<'tcx>) -> String {
        match ty.kind() {
            ty::Adt(adt, _) => self.definition_key(adt.did()),
            ty::Ref(_, inner, _) => format!("&{}", self.type_key(*inner)),
            ty::Slice(_) => "[]".to_owned(),
            ty::Array(..) => "[;]".to_owned(),
            _ if ty.is_primitive() || ty.is_str() => ty.to_string(),
            _ => "_".to_owned(),
        }
    }
}

fn matched(rule: &Rule, operation: String, assumptions: &'static [Assumption]) -> RuleMatch {
    let may_exhaust = match (rule.shortage, rule.coverage) {
        (Shortage::Returned, _) => false,
        (Shortage::Fatal, _) => true,
        (
            Shortage::Derived,
            Coverage::Complete | Coverage::ExceptArguments | Coverage::Missing(_),
        ) => rule.may_allocate,
        (
            Shortage::Derived,
            Coverage::Partial
            | Coverage::PartialAddress
            | Coverage::PartialThreadLocal
            | Coverage::FormatArgument,
        ) => false,
    };

    RuleMatch {
        id: rule_id(rule.id),
        operation,
        services: rule.services.iter().copied().collect(),
        may_allocate: rule.may_allocate,
        may_exhaust,
        coverage: rule.coverage,
        assumptions,
    }
}

fn rule_id(id: &'static str) -> RuleId {
    id.parse().expect("the inventory only has valid rule IDs")
}

/// Lists what a rule can name in the standard library
#[cfg(test)]
fn definitions(book: &RuleBook<'_>) -> impl Iterator<Item = (DefId, String)> {
    use rustc_span::def_id::DefIndex;

    let tcx = book.tcx;
    tcx.crates(())
        .iter()
        .filter(|krate| book.origin(**krate) == Origin::Standard)
        .flat_map(move |krate| {
            (0..tcx.num_extern_def_ids(*krate)).map(|index| DefId {
                krate: *krate,
                index: DefIndex::from_usize(index),
            })
        })
        .filter(move |def_id| {
            matches!(
                tcx.def_kind(*def_id),
                DefKind::Fn | DefKind::AssocFn | DefKind::Struct | DefKind::Trait
            )
        })
        .map(|def_id| (def_id, book.definition_key(def_id)))
}

/// Returns the paths named by the inventory that no definition of the sysroot has
#[cfg(test)]
pub fn unbound_paths(tcx: TyCtxt<'_>) -> Vec<&'static str> {
    let book = RuleBook::new(tcx);
    let keys = definitions(&book)
        .map(|(_, key)| key)
        .collect::<std::collections::HashSet<_>>();
    let methods = STREAM_METHODS
        .iter()
        .map(|(path, ..)| *path)
        .chain([STRING_WRITE])
        .chain(ADOPTIONS);
    let handles = HANDLES.iter().map(|(path, _)| *path);

    RULES
        .iter()
        .map(|rule| rule.path)
        .chain(methods)
        .chain(handles)
        .chain(HEAPS.iter().copied())
        .chain([ALLOCATOR])
        .filter(|path| !keys.contains(*path))
        .collect()
}

/// Returns the rules whose definition has an allocator parameter
///
/// # Panics
///
/// Panics when such a rule states more than heap storage, because it is dropped for other allocators
#[cfg(test)]
pub fn allocator_rules(tcx: TyCtxt<'_>) -> Vec<&'static str> {
    let book = RuleBook::new(tcx);
    let mut paths = definitions(&book)
        .filter(|(def_id, _)| book.allocator_parameters(*def_id).next().is_some())
        .filter_map(|(_, key)| book.standard.get(key.as_str()))
        .map(|rule| {
            assert!(rule.services.is_empty(), "{rule:?}");
            assert_eq!(rule.coverage, Coverage::Partial, "{rule:?}");
            rule.path
        })
        .collect::<Vec<_>>();
    paths.sort_unstable();

    paths
}

/// Returns every function of `alloc` that [`RuleBook::find_panic`] takes for a panic
#[cfg(test)]
pub fn panics_of_alloc(tcx: TyCtxt<'_>) -> Vec<String> {
    let book = RuleBook::new(tcx);
    let mut paths = definitions(&book)
        .filter(|(def_id, key)| {
            tcx.crate_name(def_id.krate).as_str() == "alloc"
                && !book.standard.contains_key(key.as_str())
        })
        .filter_map(|(def_id, key)| book.find_panic(def_id, key))
        .map(|rule| rule.operation)
        .collect::<Vec<_>>();
    paths.sort_unstable();

    paths
}
