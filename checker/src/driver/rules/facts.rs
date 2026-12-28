//! What a rule says about each fact, reviewed one by one
//!
//! A rule can replace a body, and then it hides everything the body does. A review of services
//! says nothing about copies or loops, so every fact has a list of its own. A rule that is missing
//! from a list is unreviewed for that fact, and a new rule starts unreviewed for all of them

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
}

#[cfg(test)]
mod tests {
    use super::{Loops, Requests, Reviewed, RuleMatch, Transfers};
    use crate::driver::rules::{Coverage, NONE, matched, rule};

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
}
