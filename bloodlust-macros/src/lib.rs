//! Attribute macro for the `bloodlust` crate
//!
//! Depend on `bloodlust` and use its `contract` re-export instead of naming this crate

use proc_macro::TokenStream;

use crate::expand::{Markers, runtime_crate};

mod condition;
mod expand;
mod function;
mod policy;

/// Declares host services, heap, copy and stack limits, step coverage, and freedom from waits, from
/// panics and from listed sources of variation for a function
///
/// ```text
/// #[contract(effects(<service>, ...))]
/// #[contract(requires(n <= 4096), ensures(|r| r == n + 7))]
/// #[contract(effects(<service>, ...), no_alloc)]
/// #[contract(effects(<service>, ...), no_alloc(runtime))]
/// #[contract(effects(<service>, ...), no_copy)]
/// #[contract(effects(<service>, ...), steps)]
/// #[contract(effects(<service>, ...), no_block)]
/// #[contract(effects(<service>, ...), deterministic)]
/// #[contract(effects(<service>, ...), no_panic)]
/// #[contract(effects(<service>, ...), requires(n > 0), no_panic(if_valid))]
/// #[contract(effects(<service>, ...), budget(allocations = <u64>, copies = <u64>, stack = <u64>))]
/// #[contract(effects(<service>, ...), budget(allocations = <u64>, bytes = <u64>, runtime))]
/// ```
///
/// Services are `fs`, `net`, `stdio`, `clock`, `env` and `process`, in any order. `effects(...)`
/// is required unless the contract contains only `requires` or `ensures`. A budget uses unsuffixed
/// decimal integers. Leave the budget out to make no claim about allocation
///
/// A contract needs a safe, synchronous function with a body and the Rust ABI. It can be a
/// method or associated function in an `impl`. Type and const parameters, trait bounds and
/// `impl Trait` arguments are supported. A `const fn` cannot have a `runtime` limit
///
/// The static check lists calls and drops selected by the caller's bounds separately.
/// It checks callbacks and values passed to those calls. The run-time budget includes
/// all work in the measured body, including work done by the caller’s types
///
/// Limits on copies, and on more than zero heap requests without `runtime`, require a bound on the
/// entire call. `steps` requires a charge on every cycle in it. A caller-selected method or drop can
/// do unknown work, including running a supplied callback repeatedly, so it fails these clauses
///
/// `no_copy` means `budget(copies = 0)`. Only `cargo bloodlust check` enforces logical copy limits.
/// Cloning an owning collection or collecting `a.iter().copied()` counts as a copy. A loop with
/// `push`, `s.chars().collect()`, `a.iter().map(|x| *x).collect()` and `swap_with_slice` do not.
/// Arrays are values, so cloning a `Box<[T; N]>` does not copy a buffer. Each element can still
/// clone buffers of its own
///
/// Choose one allocation clause. `no_alloc` asks `cargo bloodlust check` to reject possible heap
/// requests, and `budget(allocations = n)` to reject more than `n` of them on any path. Both add no
/// code to the program and need just the `contract` feature. Without the checker nothing enforces
/// them
///
/// `budget(allocations = 0)` means the same as `no_alloc`. In a generic function, both leave the
/// requests of the caller’s types to the caller, and the checker lists those calls
///
/// `runtime` adds a guard to each call. `no_alloc(runtime)` and a limit of zero keep the check above.
/// Only the guard enforces a higher limit, and the checker reports the bound that it finds. A limit on `bytes` always needs
/// `runtime`, because the checker does not count bytes. These guards need the `budget` feature of
/// `bloodlust`, which is on by default. Without it they are a compile error.
/// Use `cargo bloodlust check` for services, copies, `no_block`, `deterministic` and `steps`. The
/// `steps` clause requires every cycle to spend from a step budget supplied by the caller or a loan from that budget
///
/// `no_block` asks the checker to reject every path to a known operation that may wait for a lock,
/// another thread, a timer or I/O, even when it rarely does. `Mutex::try_lock`, atomics and waking
/// another thread pass. The clause promises no time limit. A loop that spins passes, and so does
/// an allocation, whose allocator can take a lock of its own. Add `no_alloc` to exclude that
///
/// `deterministic` asks the checker to reject every path to a listed source of variation, such as a
/// clock, a hash table, an address, an atomic, a mutable static or floating point arithmetic. It
/// compares calls of the same build with the same input. A pass means that there are no listed
/// sources of variation, and does not prove equal results
///
/// `requires` checks the inputs before the body. `ensures` checks an owned Copy result on each
/// normal return, with the original input values. Use primitive integers, booleans, shared slice
/// lengths, lossless `from` conversions and checked arithmetic. Put `#[requires_fn(name)]` below
/// the contract to generate a private input predicate for a proof or a caller
///
/// `budget(stack = n)` limits the bytes of stack that a call uses, together with everything that it
/// calls. Only `cargo bloodlust build` can judge it, because the limit is about the machine code of
/// one finished executable. `cargo bloodlust check` lists it as not run. The function needs one
/// body, so it cannot be generic, and it gets no run-time guard for the stack. A condition that
/// can still panic in that executable leaves the stack bound unknown
///
/// `no_panic` says that no call can start or resume a panic, not even one that it would catch. It is
/// also about one finished executable, so `cargo bloodlust build` judges it and the same rule for
/// generic functions applies. The guard of a `runtime` limit can panic itself, so
/// combine `no_panic` with plain `no_alloc`. Both `requires` and `ensures` count if their panic paths remain
///
/// `no_panic(if_valid)` needs `requires` in this contract. The guarantee is conditional on the
/// caller meeting it. The check still runs, and a failure in any callee or in `ensures` counts
///
/// # Panics
///
/// A false condition or failed arithmetic in a condition panics in every build
///
/// A function with a `runtime` limit panics before its body when the thread is not
/// prepared, and after its body when the budget was exceeded or could not be measured
#[proc_macro_attribute]
pub fn contract(args: TokenStream, item: TokenStream) -> TokenStream {
    expand::contract(
        args.into(),
        item.into(),
        Markers::from_environment(),
        runtime_crate,
    )
    .into()
}
