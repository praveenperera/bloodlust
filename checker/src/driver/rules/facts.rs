//! What a rule says about each fact, reviewed one by one
//!
//! A rule can replace a body, and then it hides everything the body does. A review of services
//! says nothing about copies or loops, so every fact has a list of its own. A rule that is missing
//! from a list is unreviewed for that fact, and a new rule starts unreviewed for all of them

use bloodlust_checker::{
    graph::{Variation, Waiting},
    policy::{Service, ServiceSet},
};

use super::RuleMatch;

/// Review of one fact, where a missing one is never an answer
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reviewed<T> {
    /// Nobody looked at this fact, so it is unknown wherever the rule hides the body
    Unreviewed,
    /// The operation does exactly this, apart from the calls that keep their own edges
    As(T),
}

/// Heap requests of one execution
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Requests {
    /// The operation never asks the heap
    None,
    /// The operation asks at most once
    AtMostOne,
}

/// Buffer contents that the operation moves or duplicates
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfers {
    /// Nothing, or raw copies that the calling operation accounts for
    None,
    /// The allocator can move a live region, even when the caller keeps the same handle
    Resize,
    /// No duplicate, but an opaque sink can grow any number of times
    Formatting,
}

/// Repeated work inside the operation
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loops {
    /// No loop
    None,
    /// Loops that end by the named input
    Bounded(&'static str),
}

impl RuleMatch {
    /// Returns the review of heap requests. A service can make any number of them
    pub fn requests(&self) -> Reviewed<Requests> {
        if !self.may_allocate {
            return Reviewed::As(Requests::None);
        }

        match self.id.as_str() {
            "alloc::global-alloc"
            | "alloc::global-alloc-zeroed"
            | "alloc::global-realloc"
            | "alloc::global-grow"
            | "alloc::global-shrink"
            | "alloc::box-new"
            | "alloc::string-clone"
            | "alloc::system-alloc"
            | "alloc::system-alloc-zeroed"
            | "alloc::system-realloc"
            | "alloc::system-grow" => Reviewed::As(Requests::AtMostOne),
            _ => Reviewed::Unreviewed,
        }
    }

    /// Returns the review of copies and relocations
    pub fn transfers(&self) -> Reviewed<Transfers> {
        let transfers = match self.id.as_str() {
            // the initializer, user callback and any displaced value have their own edges
            "tls::register" if !self.may_allocate => Transfers::None,
            "tls::local-key" => Transfers::None,
            // these container rules are partial. Follow the actual allocator and element code
            "support::zero-sized"
            | "alloc::vec-with-capacity"
            | "alloc::vec-push"
            | "alloc::vec-reserve"
            | "alloc::vec-extend"
            | "alloc::raw-vec-grow"
            | "alloc::raw-vec-allocate"
            | "alloc::string-grow"
            | "alloc::string-with-capacity"
            | "alloc::slice-to-vec" => Transfers::None,
            "alloc::global-grow"
            | "alloc::global-realloc"
            | "alloc::global-shrink"
            | "alloc::system-grow"
            | "alloc::system-realloc" => Transfers::Resize,
            // these primitives create empty storage or release it. Raw copies are charged at the
            // caller
            "alloc::global-alloc"
            | "alloc::global-alloc-zeroed"
            | "alloc::system-alloc"
            | "alloc::system-alloc-zeroed"
            | "alloc::box-new"
            | "alloc::string-clone"
            | "support::deallocate"
            | "support::memory-intrinsic"
            | "support::storage-exhaustion"
            | "support::panic-machinery"
            | "support::process-termination"
            | "meter::enter-budget"
            | "meter::budget-guard-drop"
            | "support::text-scan"
            | "support::number-text"
            | "support::integer-arithmetic"
            | "support::time-arithmetic"
            | "support::error-kind"
            | "support::cpu-features"
            // the Linux seed fills fresh storage from the operating system
            | "fs::hash-seed"
            | "support::lock"
            | "support::wake"
            | "clock::instant-now"
            | "clock::instant-elapsed"
            | "clock::system-time-now"
            | "clock::system-time-elapsed"
            | "format::argument"
            | "fs::handle-drop"
            | "net::handle-drop"
            | "stdio::handle-drop"
            | "process::pipe-drop" => Transfers::None,
            // formatting is not duplication
            "alloc::format" | "alloc::string-format" => Transfers::Formatting,
            _ => return Reviewed::Unreviewed,
        };

        Reviewed::As(transfers)
    }

    /// Returns the review of loops
    ///
    /// The UTF-8 scan advances by a byte or a word, and the substring search advances either a
    /// needle index or the search window. Both inputs are finite slices
    pub fn loops(&self) -> Reviewed<Loops> {
        let loops = match self.id.as_str() {
            // storage without a destructor runs only the initializer and displaced value edges
            "tls::register" if !self.may_allocate => Loops::None,
            "alloc::string-clone" => Loops::Bounded("bounded by the byte length of the string"),
            "support::text-scan" => Loops::Bounded("bounded by the input slices"),
            "support::number-text" | "support::integer-arithmetic" => {
                Loops::Bounded("bounded by the integer width")
            }
            "support::memory-intrinsic"
                if matches!(
                    self.operation.as_str(),
                    "core::intrinsics::copy"
                        | "core::intrinsics::copy_nonoverlapping"
                        | "core::intrinsics::write_bytes"
                        | "core::intrinsics::compare_bytes"
                        | "core::intrinsics::volatile_copy_memory"
                        | "core::intrinsics::volatile_copy_nonoverlapping_memory"
                ) =>
            {
                Loops::Bounded("bounded by the length argument")
            }
            "support::memory-intrinsic"
            | "support::zero-sized"
            | "format::argument"
            | "support::panic-machinery"
            | "support::storage-exhaustion"
            | "support::process-termination"
            | "support::deallocate"
            | "support::error-kind"
            | "support::cpu-features"
            | "support::time-arithmetic"
            | "support::wake"
            | "alloc::global-alloc"
            | "alloc::global-alloc-zeroed"
            | "alloc::global-grow"
            | "alloc::global-realloc"
            | "alloc::global-shrink"
            | "alloc::box-new"
            | "alloc::system-alloc"
            | "alloc::system-alloc-zeroed"
            | "alloc::system-grow"
            | "alloc::system-realloc"
            | "meter::enter-budget"
            | "meter::budget-guard-drop" => Loops::None,
            _ => return Reviewed::Unreviewed,
        };

        Reviewed::As(loops)
    }

    /// Returns the review of waiting, in the words of the graph
    ///
    /// A wait is a possible stop until a lock, another thread, a timer or a device allows the
    /// operation to go on. It counts even when it is rare. The time that an operation spends on its
    /// own work is no wait, and neither is the storage that it asks an allocator for
    pub fn waiting(&self) -> Waiting {
        match self.id.as_str() {
            "support::lock" => match self.operation.as_str() {
                "std::sys::sync::mutex::futex::Mutex::wake"
                | "std::panicking::panic_count::is_zero_slow_path" => Waiting::Never,
                _ => Waiting::Possible,
            },
            // exit runs the cleanup once, which flushes the standard output, before it leaves
            "support::process-termination" => match self.operation.as_str() {
                "std::process::exit" | "std::process::ExitCode::exit_process" => Waiting::Possible,
                _ => Waiting::Never,
            },
            // the initializer of another thread has to end first
            "support::once" | "support::lazy" => Waiting::Possible,
            "support::lock-wait" | "task::sleep" | "task::park" | "task::join" => Waiting::Possible,
            // a new thread needs its stack, and a scope joins its threads
            "task::thread-spawn" | "task::thread-scope" => Waiting::Possible,
            // the process has one lock for its environment
            "env::var" | "env::var-os" | "env::vars" | "env::temp-dir" | "env::change" => {
                Waiting::Possible
            }
            // the C library takes its own lock to register a destructor
            "tls::register" if self.may_allocate => Waiting::Unreviewed,
            "tls::register"
            | "tls::local-key"
            | "clock::instant-now"
            | "clock::instant-elapsed"
            | "clock::system-time-now"
            | "clock::system-time-elapsed"
            | "process::id"
            | "support::wake"
            | "support::zero-sized"
            | "support::memory-intrinsic"
            | "support::buffer-data"
            | "support::text-scan"
            | "support::number-text"
            | "support::integer-arithmetic"
            | "support::time-arithmetic"
            | "support::numeric-address"
            | "support::error-kind"
            | "support::cpu-features"
            | "support::catch-unwind"
            | "support::deallocate"
            | "support::storage-exhaustion"
            | "support::panic-machinery"
            | "format::argument"
            | "meter::enter-budget"
            | "meter::budget-guard-drop"
            | "alloc::box-new"
            | "alloc::format"
            | "alloc::global-alloc"
            | "alloc::global-alloc-zeroed"
            | "alloc::global-grow"
            | "alloc::global-realloc"
            | "alloc::global-shrink"
            | "alloc::lossy-text"
            | "alloc::path-join"
            | "alloc::raw-vec-allocate"
            | "alloc::raw-vec-grow"
            | "alloc::slice-to-vec"
            | "alloc::string-clone"
            | "alloc::string-format"
            | "alloc::string-grow"
            | "alloc::string-try-reserve"
            | "alloc::string-with-capacity"
            | "alloc::system-alloc"
            | "alloc::system-alloc-zeroed"
            | "alloc::system-grow"
            | "alloc::system-realloc"
            | "alloc::vec-extend"
            | "alloc::vec-push"
            | "alloc::vec-reserve"
            | "alloc::vec-with-capacity" => Waiting::Never,
            // a disk, a peer, a terminal or a child process answers when it can. A socket can be
            // set to return at once, but the type of the handle does not say so
            _ if [Service::Fs, Service::Net, Service::Stdio, Service::Process]
                .into_iter()
                .any(|service| self.services.contains(service)) =>
            {
                Waiting::Possible
            }
            _ => Waiting::Unreviewed,
        }
    }
}

/// Returns the review of variation, in the words of the graph
///
/// A source of variation is an operation whose result can differ between two calls of the same
/// build with the same input, whether or not anything depends on that result. Each host service is
/// one, even for a write, because the host answers. Running out of storage and the end of the
/// process are no results, and [`crate::driver::visit`] looks at the operations that report a
/// failed request to their caller
pub(super) fn variation(id: &str, operation: &str, services: ServiceSet) -> Variation {
    if !services.is_empty() {
        return Variation::Possible;
    }
    match id {
        // shared state that other threads change, and results that depend on when they do
        "support::lock" | "support::lock-wait" | "support::wake" | "support::once"
        | "support::lazy" | "task::thread-spawn" | "task::thread-scope" | "task::sleep"
        | "task::park" | "task::join" => Variation::Possible,
        // a thread-local value belongs to the thread and keeps what earlier calls stored
        "tls::register" | "tls::local-key" => Variation::Possible,
        // the caller gets the failure of the allocator
        "alloc::string-try-reserve" => Variation::Possible,
        // stores the function that prints an address
        "format::argument" if operation == "core::fmt::rt::Argument::new_pointer" => {
            Variation::Possible
        }
        // exit runs the functions that others registered
        "support::process-termination" => match operation {
            "std::process::abort" | "core::intrinsics::abort_immediate" => Variation::Never,
            _ => Variation::Unreviewed,
        },
        // some use the address of their input to pick a word at a time, which changes the speed
        // and not the result
        "support::text-scan" => Variation::Never,
        "support::buffer-data" => match operation {
            "core::slice::memchr::memrchr_aligned"
            | "alloc::rcs::rc::rc_inner_layout_for_value_layout"
            | "<alloc::string::String::retain::SetLenOnDrop as core::ops::drop::Drop>::drop"
            | "<alloc::string::Drain as core::ops::drop::Drop>::drop" => Variation::Never,
            _ => Variation::Unreviewed,
        },
        // a path is plain text, and these never ask the system about it
        "support::path-data" | "alloc::path-copy" if operation.starts_with("std::path::") => {
            Variation::Never
        }
        // the answer comes from the processor that runs the build
        "support::cpu-features" => Variation::Possible,
        // storage has contents only after a write, and its address is judged where it is read. A
        // failure ends the process or is judged where user code asks for the storage
        "alloc::box-new"
        | "alloc::format"
        | "alloc::global-alloc"
        | "alloc::global-alloc-zeroed"
        | "alloc::global-grow"
        | "alloc::global-realloc"
        | "alloc::global-shrink"
        | "alloc::lossy-text"
        | "alloc::path-join"
        | "alloc::raw-vec-allocate"
        | "alloc::raw-vec-grow"
        | "alloc::slice-to-vec"
        | "alloc::string-clone"
        | "alloc::string-format"
        | "alloc::string-grow"
        | "alloc::string-with-capacity"
        | "alloc::system-alloc"
        | "alloc::system-alloc-zeroed"
        | "alloc::system-grow"
        | "alloc::system-realloc"
        | "alloc::vec-extend"
        | "alloc::vec-push"
        | "alloc::vec-reserve"
        | "alloc::vec-with-capacity"
        | "support::deallocate"
        | "support::storage-exhaustion"
        | "support::zero-sized" => Variation::Never,
        // values that depend only on the arguments
        "support::number-text"
        | "support::integer-arithmetic"
        | "support::time-arithmetic"
        | "support::numeric-address"
        | "support::error-kind"
        | "format::argument" => Variation::Never,
        // a panic carries its message and its place in the source. The payload and the callback
        // have edges of their own, and the panic hook is outside of the clause
        "support::panic-machinery" | "support::catch-unwind" => Variation::Never,
        // a meter only panics, and compares its counts with fixed limits
        "meter::enter-budget" | "meter::budget-guard-drop" => Variation::Never,
        _ => Variation::Unreviewed,
    }
}

#[cfg(test)]
mod tests {
    use bloodlust_checker::graph::Waiting;

    use super::{
        Loops, Requests, Reviewed, RuleMatch, ServiceSet, Transfers, Variation, variation,
    };
    use crate::driver::rules::{Coverage, NONE, Service, matched, rule};

    fn found(id: &'static str, operation: &str, may_allocate: bool) -> RuleMatch {
        let rule = rule("", id, NONE, may_allocate, Coverage::Complete);
        matched(&rule, operation.to_owned(), &[])
    }

    #[test]
    fn a_rule_without_a_review_gives_no_answer() {
        let new = found("fs::read", "std::fs::read::inner", true);
        assert_eq!(new.requests(), Reviewed::Unreviewed);
        assert_eq!(new.transfers(), Reviewed::Unreviewed);
        assert_eq!(new.loops(), Reviewed::Unreviewed);

        // one reviewed fact says nothing about another
        let seed = found(
            "fs::hash-seed",
            "std::sys::random::hashmap_random_keys",
            false,
        );
        assert_eq!(seed.requests(), Reviewed::As(Requests::None));
        assert_eq!(seed.transfers(), Reviewed::As(Transfers::None));
        assert_eq!(seed.loops(), Reviewed::Unreviewed);
    }

    #[test]
    fn a_review_can_depend_on_the_operation_and_the_storage() {
        let storage = found("tls::register", "std::thread::local::LocalKey::set", false);
        assert_eq!(storage.loops(), Reviewed::As(Loops::None));
        assert_eq!(storage.transfers(), Reviewed::As(Transfers::None));
        let registers = found("tls::register", "std::thread::local::LocalKey::set", true);
        assert_eq!(registers.requests(), Reviewed::Unreviewed);
        assert_eq!(registers.loops(), Reviewed::Unreviewed);
        assert_eq!(registers.transfers(), Reviewed::Unreviewed);

        let copy = found("support::memory-intrinsic", "core::intrinsics::copy", false);
        assert_eq!(
            copy.loops(),
            Reviewed::As(Loops::Bounded("bounded by the length argument"))
        );
        let size = found(
            "support::memory-intrinsic",
            "core::intrinsics::size_of",
            false,
        );
        assert_eq!(size.loops(), Reviewed::As(Loops::None));
    }

    #[test]
    fn a_wait_belongs_to_the_operation_and_not_to_its_name() {
        let waits = |id: &'static str, operation: &str| found(id, operation, false).waiting();

        // one rule covers a lock that waits and the wake that ends the wait
        let lock = "std::sys::sync::mutex::futex::Mutex::lock_contended";
        assert_eq!(waits("support::lock", lock), Waiting::Possible);
        let wake = "std::sys::sync::mutex::futex::Mutex::wake";
        assert_eq!(waits("support::lock", wake), Waiting::Never);

        let end = "support::process-termination";
        assert_eq!(waits(end, "std::process::exit"), Waiting::Possible);
        assert_eq!(waits(end, "std::process::abort"), Waiting::Never);

        // a service is reason enough to expect a wait, and only the clock and a number have a review
        let read = matched(
            &rule("", "fs::read", &[Service::Fs], true, Coverage::Complete),
            "std::fs::read::inner".to_owned(),
            &[],
        );
        assert_eq!(read.waiting(), Waiting::Possible);
        let clock = "std::time::Instant::now";
        assert_eq!(waits("clock::instant-now", clock), Waiting::Never);
        assert_eq!(waits("env::args", "std::env::args"), Waiting::Unreviewed);

        // the C library can take a lock of its own when it registers a destructor
        let set = "std::thread::local::LocalKey::set";
        assert_eq!(found("tls::register", set, false).waiting(), Waiting::Never);
        let registers = found("tls::register", set, true);
        assert_eq!(registers.waiting(), Waiting::Unreviewed);
    }

    #[test]
    fn a_rule_without_a_review_of_variation_gives_no_pass() {
        let varies = |id: &str, operation: &str| variation(id, operation, ServiceSet::EMPTY);

        // a service is a source, whatever the rule is called
        let clock = ServiceSet::from_iter([Service::Clock]);
        assert_eq!(variation("alloc::vec-push", "", clock), Variation::Possible);
        let push = "alloc::vec::Vec::push";
        assert_eq!(varies("alloc::vec-push", push), Variation::Never);

        // one rule covers the text of a number and the text of an address
        let number = "core::fmt::rt::Argument::new_lower_hex";
        assert_eq!(varies("format::argument", number), Variation::Never);
        let pointer = "core::fmt::rt::Argument::new_pointer";
        assert_eq!(varies("format::argument", pointer), Variation::Possible);

        // a path is text, and the other operations of the rule look at more
        let join = "std::path::Path::file_name";
        assert_eq!(varies("support::path-data", join), Variation::Never);
        let other = "std::ffi::os_str::OsStr::to_str";
        assert_eq!(varies("support::path-data", other), Variation::Unreviewed);

        let end = "support::process-termination";
        assert_eq!(varies(end, "std::process::abort"), Variation::Never);
        assert_eq!(varies(end, "std::process::exit"), Variation::Unreviewed);
        assert_eq!(varies("unreviewed", "core::new"), Variation::Unreviewed);
    }
}
