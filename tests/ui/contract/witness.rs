//! Stands in for the `bloodlust_check` tool, so that stable Rust can read an emitted marker

use proc_macro::{TokenStream, TokenTree};

/// Leaves both the body and the remaining attributes for the next macro
#[proc_macro_attribute]
pub fn pass(_: TokenStream, item: TokenStream) -> TokenStream {
    item
}

/// Keeps the item and adds a constant named after the function with the marker arguments
#[proc_macro_attribute]
pub fn v2(args: TokenStream, item: TokenStream) -> TokenStream {
    let mut tokens = item.clone().into_iter();
    tokens
        .find(|token| matches!(token, TokenTree::Ident(ident) if ident.to_string() == "fn"))
        .expect("a marker belongs to a function");
    let name = tokens.next().expect("a function name").to_string();
    let args = args.to_string();

    let constant = format!("const {}: &str = {args:?};", name.to_uppercase());
    let mut output: TokenStream = constant.parse().expect("a valid constant");
    output.extend(item);

    output
}

/// Leaves the compiler's input example in its failure function
#[proc_macro_attribute]
pub fn witness(_: TokenStream, item: TokenStream) -> TokenStream {
    item
}
