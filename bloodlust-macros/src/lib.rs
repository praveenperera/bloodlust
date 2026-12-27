//! Attribute macro for the `bloodlust` crate
//!
//! Depend on `bloodlust` and use its `contract` re-export instead of naming this crate

use proc_macro::TokenStream;

use crate::expand::{Markers, runtime_crate};

mod expand;
mod function;
mod policy;

/// Declares host services, heap and copy limits and step coverage for a function
///
/// ```text
/// #[contract(effects(<service>, ...))]
/// #[contract(effects(<service>, ...), no_alloc)]
/// #[contract(effects(<service>, ...), no_copy)]
/// #[contract(effects(<service>, ...), steps)]
/// #[contract(effects(<service>, ...), budget(allocations = <u64>, bytes = <u64>, copies = <u64>))]
/// ```
///
/// Services are `fs`, `net`, `stdio`, `clock`, `env` and `process`, in any order. `effects(...)`
/// is required even when it is empty. A budget needs one or more fields, written as unsuffixed
/// decimal integers. Leave the budget out to make no claim about allocation
///
/// `no_copy` means `budget(copies = 0)`. Only `cargo bloodlust check` enforces logical copy limits.
///
/// The function must be a synchronous, safe, free function with the Rust ABI and a body. It can
/// borrow with named lifetimes, but it cannot have type or const parameters or `impl Trait`
/// arguments
///
/// `no_alloc` and heap limits need the `budget` feature of `bloodlust`, which is on by default.
/// Without it they are a compile error, so no limit is ever accepted and then not enforced
///
/// On stable Rust the macro checks the syntax and enforces heap limits at run time.
/// Use `cargo bloodlust check` for services, copies and `steps`. The `steps` clause requires
/// every cycle to spend from a step budget supplied by the caller or a loan from that budget
///
/// # Panics
///
/// A function with a heap limit panics before its body when the thread is not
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
