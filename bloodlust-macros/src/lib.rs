//! Attribute macro for the `bloodlust` crate
//!
//! Depend on `bloodlust` and use its `contract` re-export instead of naming this crate

use proc_macro::TokenStream;

use crate::expand::{Markers, runtime_crate};

mod expand;
mod function;
mod policy;

/// Marks a contracted item until its other attributes have expanded
#[doc(hidden)]
#[proc_macro_attribute]
pub fn __bloodlust_contracted(_: TokenStream, item: TokenStream) -> TokenStream {
    item
}

/// Declares the host services and allocation budget of a function
///
/// ```text
/// #[contract(effects(<service>, ...))]
/// #[contract(effects(<service>, ...), no_alloc)]
/// #[contract(effects(<service>, ...), no_alloc(static))]
/// #[contract(effects(<service>, ...), budget(allocations = <u64>, bytes = <u64>))]
/// ```
///
/// Services are `fs`, `net`, `stdio`, `clock`, `env` and `process`, in any order. `effects(...)`
/// is required even when it is empty. A budget needs one or both fields, written as unsuffixed
/// decimal integers. Leave the budget out to make no claim about allocation
///
/// The function must be a synchronous, safe, free function with the Rust ABI and a body. It can
/// borrow with named lifetimes, but it cannot have type or const parameters or `impl Trait`
/// arguments
///
/// Choose one allocation clause. Both forms of `no_alloc` ask `cargo bloodlust check` to reject
/// possible heap requests. Only the checker enforces `no_alloc(static)`. It needs just the
/// `contract` feature and adds no run-time guard, even with all features enabled
///
/// Plain `no_alloc` and `budget(...)` add run-time guards. They need the `budget` feature of
/// `bloodlust`, which is on by default. Without it they are a compile error. Only the separate
/// `cargo bloodlust check` command checks services
///
/// # Panics
///
/// A function with `no_alloc` or `budget(...)` panics before its body when the thread is not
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
