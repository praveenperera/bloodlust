//! Attribute macro for the `bloodlust` crate
//!
//! Depend on `bloodlust` and use its `contract` re-export instead of naming this crate

use proc_macro::TokenStream;
use quote::ToTokens;
use syn::{ItemFn, parse_macro_input};

/// Declares the host services and allocation budget of a function
///
/// ```text
/// #[contract(effects(<service>, ...))]
/// #[contract(effects(<service>, ...), no_alloc)]
/// #[contract(effects(<service>, ...), budget(allocations = <u64>, bytes = <u64>))]
/// ```
///
/// Services are `fs`, `net`, `stdio`, `clock`, `env` and `process`. `effects(...)` is required
/// even when it is empty. A budget needs one or both fields
///
/// On stable Rust this never checks services. That needs the separate `cargo bloodlust` command
///
/// # M0 placeholder
///
/// The item must be a function with a body. It is emitted unchanged, the arguments are not
/// validated, and no budget is enforced yet
#[proc_macro_attribute]
pub fn contract(_args: TokenStream, item: TokenStream) -> TokenStream {
    let function = parse_macro_input!(item as ItemFn);

    function.into_token_stream().into()
}
