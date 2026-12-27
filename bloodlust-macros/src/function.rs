//! The annotated item, restricted to functions that a contract can cover

use proc_macro2::{Delimiter, Group, Span, TokenStream, TokenTree};
use quote::{ToTokens, quote, quote_spanned};
use syn::{
    Attribute, Error, FnArg, GenericParam, LitStr, Path, Result, Signature, Token, Type,
    Visibility, WherePredicate,
    parse::{Parse, ParseStream, Parser},
};

const MULTIPLE_CONTRACTS: &str =
    "multiple contracts on one function, merge them into one `#[contract(...)]`";

/// Any item, split only as far as needed to find other contracts on it
pub struct Item {
    attributes: Vec<Attribute>,
    rest: TokenStream,
}

impl Parse for Item {
    fn parse(input: ParseStream<'_>) -> Result<Self> {
        Ok(Self {
            attributes: Attribute::parse_outer(input)?,
            rest: input.parse()?,
        })
    }
}

impl Item {
    /// Keeps the original signature and body while other attributes expand
    pub fn without_guard(
        &self,
        runtime_crate: impl FnOnce(Span) -> Result<TokenStream>,
    ) -> Result<TokenStream> {
        let Self { attributes, rest } = self;
        if attributes.is_empty() {
            return Ok(rest.clone());
        }
        // a later attribute can be an alias of contract. The last attribute removes itself
        // after any such alias has had a chance to see it
        let runtime = runtime_crate(Span::mixed_site())?;
        Ok(quote!(#(#attributes)* #[#runtime::__private::__bloodlust_contracted] #rest))
    }

    /// Returns the item without any contract, so that a rejected one reports only its own error
    pub fn into_uncontracted(self) -> TokenStream {
        let attributes = self
            .attributes
            .iter()
            .filter(|attribute| !is_contract(attribute.path()));
        let rest = &self.rest;

        quote!(#(#attributes)* #rest)
    }
}

/// A synchronous, safe and non-generic function with the Rust ABI and a body
///
/// The body stays unparsed, because its syntax belongs to the compiler and not to this crate
pub struct Function {
    pub attributes: Vec<Attribute>,
    pub visibility: Visibility,
    pub signature: Signature,
    pub body: Body,
}

impl Function {
    /// Rebuilds the function around new statements, with a note that it has its contract
    pub fn with_statements(&self, statements: &TokenStream) -> TokenStream {
        let Self {
            attributes,
            visibility,
            signature,
            body,
        } = self;
        let inner_attributes = &body.inner_attributes;
        let note = note();
        let mut block = Group::new(
            Delimiter::Brace,
            quote!(#(#inner_attributes)* #note #statements),
        );
        block.set_span(body.block.span());

        quote!(#(#attributes)* #visibility #signature #block)
    }
}

/// Body of a function
pub struct Body {
    /// Attributes such as `#![allow(...)]`, which are only valid at the start of the function
    pub inner_attributes: Vec<Attribute>,
    /// Everything else, as one block
    pub block: TokenTree,
}

impl TryFrom<&Item> for Function {
    type Error = Error;

    fn try_from(item: &Item) -> Result<Self> {
        let mut errors = Errors::default();
        if let Some(other) = item
            .attributes
            .iter()
            .find(|attribute| is_contract(attribute.path()))
        {
            errors.push(Error::new_spanned(other, MULTIPLE_CONTRACTS));
        } else if item.attributes.iter().any(|attr| {
            attr.path()
                .segments
                .last()
                .is_some_and(|segment| segment.ident == "__bloodlust_contracted")
        }) || has_note(item.rest.clone())
        {
            errors.push(Error::new(Span::call_site(), MULTIPLE_CONTRACTS));
        }

        let parse = |input: ParseStream<'_>| {
            let visibility = input.parse()?;
            if !starts_function(input) {
                return Err(Error::new(
                    input.span(),
                    "a contract needs a free function, move it to the function it describes",
                ));
            }
            let signature: Signature = input.parse()?;
            if input.peek(Token![;]) {
                return Err(Error::new_spanned(
                    signature,
                    "a contract needs a function with a body, move it to the implementation",
                ));
            }

            Ok((visibility, signature, input.parse::<Body>()?))
        };

        match parse.parse2(item.rest.clone()) {
            Ok((visibility, signature, body)) => {
                reject_unsupported(&signature, &mut errors);
                errors.finish()?;

                Ok(Self {
                    attributes: item.attributes.clone(),
                    visibility,
                    signature,
                    body,
                })
            }
            Err(error) => Err(errors.with(error)),
        }
    }
}

impl Body {
    /// Returns what the block contains, or anything else unchanged for the compiler to reject
    pub fn statements(&self) -> TokenStream {
        match &self.block {
            TokenTree::Group(group) if group.delimiter() == Delimiter::Brace => group.stream(),
            block => block.to_token_stream(),
        }
    }
}

impl Parse for Body {
    fn parse(input: ParseStream<'_>) -> Result<Self> {
        let block = unwrap_block(input.parse()?);
        let TokenTree::Group(group) = &block else {
            return Err(Error::new(block.span(), "expected a function body"));
        };
        if group.delimiter() != Delimiter::Brace {
            return Ok(Self {
                inner_attributes: Vec::new(),
                block,
            });
        }

        let split = |input: ParseStream<'_>| {
            Ok((
                Attribute::parse_inner(input)?,
                input.parse::<TokenStream>()?,
            ))
        };
        let (inner_attributes, statements) = split.parse2(group.stream())?;
        if inner_attributes.is_empty() {
            return Ok(Self {
                inner_attributes,
                block,
            });
        }

        let mut rest = Group::new(Delimiter::Brace, statements);
        rest.set_span(group.span());

        Ok(Self {
            inner_attributes,
            block: rest.into(),
        })
    }
}

/// Removes the invisible group around a block that `macro_rules!` passed on as `$body:block`
fn unwrap_block(tree: TokenTree) -> TokenTree {
    let TokenTree::Group(group) = &tree else {
        return tree;
    };
    let mut content = group.stream().into_iter();
    match (group.delimiter(), content.next(), content.next()) {
        (Delimiter::None, Some(inner), None) => unwrap_block(inner),
        _ => tree,
    }
}

/// Looks past the qualifiers for `fn`, so that `const X` and `unsafe impl` are not functions
fn starts_function(input: ParseStream<'_>) -> bool {
    let input = input.fork();
    let skip = || -> Result<()> {
        input.parse::<Option<Token![const]>>()?;
        input.parse::<Option<Token![async]>>()?;
        input.parse::<Option<Token![unsafe]>>()?;
        if input.parse::<Option<Token![extern]>>()?.is_some() {
            input.parse::<Option<LitStr>>()?;
        }

        Ok(())
    };

    skip().is_ok() && input.peek(Token![fn])
}

/// Statement that a second contract can find in a rebuilt body
///
/// Attributes are expanded one after the other, and no macro can resolve the alias of another. The
/// compiler drops the statement before it resolves names, runs lints or generates code. It declares
/// no name, so nothing can collide with it
fn note() -> TokenStream {
    quote_spanned!(Span::mixed_site()=> #[cfg(any())] const _: &str = "bloodlust contract";)
}

/// Looks for the [`note`] at any depth, because another attribute can have wrapped the body
///
/// The contract of a nested function is expanded after this one, so it has not left a note yet
fn has_note(tokens: TokenStream) -> bool {
    // the compiler spaces tokens differently once it has parsed them
    let compact = |token: &TokenTree| -> String { token.to_string().split_whitespace().collect() };
    let note: Vec<_> = note().into_iter().map(|token| compact(&token)).collect();
    let mut pending = vec![tokens];

    while let Some(tokens) = pending.pop() {
        let tokens: Vec<_> = tokens.into_iter().collect();
        let is_note = |window: &[TokenTree]| {
            let mut pairs = window.iter().zip(&note);
            pairs.all(|(token, expected)| compact(token) == *expected)
        };
        if tokens.windows(note.len()).any(is_note) {
            return true;
        }
        pending.extend(tokens.into_iter().filter_map(|token| match token {
            TokenTree::Group(group) => Some(group.stream()),
            _ => None,
        }));
    }

    false
}

/// Recognizes a contract that kept its name under any crate name, and the marker of an expanded one
///
/// This finds most repetitions before anything is expanded. The [`note`] finds the others
fn is_contract(path: &Path) -> bool {
    let is_marker = path.segments.len() == 2
        && path.segments[0].ident == "bloodlust_check"
        && path.segments[1].ident == "v1";

    is_marker
        || path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "contract")
}

fn reject_unsupported(signature: &Signature, errors: &mut Errors) {
    if let Some(token) = &signature.constness {
        errors.push(Error::new_spanned(
            token,
            "a contract cannot cover a `const fn`, remove `const` or annotate its caller",
        ));
    }
    if let Some(token) = &signature.asyncness {
        errors.push(Error::new_spanned(
            token,
            "a contract cannot cover an `async fn`, annotate a synchronous function it calls",
        ));
    }
    if let Some(token) = &signature.unsafety {
        errors.push(Error::new_spanned(
            token,
            "a contract cannot cover an `unsafe fn`, annotate a safe function around it",
        ));
    }
    if let Some(abi) = &signature.abi
        && abi.name.as_ref().is_none_or(|name| name.value() != "Rust")
    {
        errors.push(Error::new_spanned(
            abi,
            "a contract needs the Rust ABI, annotate a Rust function that this one calls",
        ));
    }

    // lifetimes are erased before the checker sees a function, so they keep it a single root
    for parameter in &signature.generics.params {
        if !matches!(parameter, GenericParam::Lifetime(_)) {
            errors.push(Error::new_spanned(
                parameter,
                "a contract cannot cover a generic function, annotate a concrete function that \
                 calls it",
            ));
        }
    }
    let predicates = signature.generics.where_clause.iter();
    for predicate in predicates.flat_map(|clause| &clause.predicates) {
        if !matches!(predicate, WherePredicate::Lifetime(_)) {
            errors.push(Error::new_spanned(
                predicate,
                "a contract cannot cover a function with trait bounds, annotate a concrete \
                 function that calls it",
            ));
        }
    }

    for input in &signature.inputs {
        match input {
            FnArg::Receiver(receiver) => errors.push(Error::new_spanned(
                receiver,
                "a contract cannot cover a method, annotate a free function around it",
            )),
            FnArg::Typed(input) => {
                if let Some(span) = find_keyword(input.ty.to_token_stream(), "impl") {
                    errors.push(Error::new(
                        span,
                        "a contract cannot cover an `impl Trait` argument, name a concrete type",
                    ));
                }
            }
        }
    }
    if let Some(variadic) = &signature.variadic {
        errors.push(Error::new_spanned(
            variadic,
            "a contract cannot cover a variadic function, annotate a Rust function that calls it",
        ));
    }

    let has_receiver = signature.receiver().is_some();
    if !has_receiver && let Some(span) = find_keyword(signature.to_token_stream(), "Self") {
        errors.push(Error::new(
            span,
            "a contract cannot cover an associated function, annotate a free function around it",
        ));
    }
}

/// Whether a `let` can repeat the return type
///
/// `impl Trait` is not allowed there. A type macro can expand to it
pub fn fits_binding(output: &Type) -> bool {
    let tokens = output.to_token_stream();

    find_keyword(tokens.clone(), "impl").is_none() && !calls_macro(tokens)
}

fn find_keyword(tokens: TokenStream, keyword: &str) -> Option<Span> {
    tokens.into_iter().find_map(|token| match token {
        TokenTree::Ident(ident) if ident == keyword => Some(ident.span()),
        TokenTree::Group(group) => find_keyword(group.stream(), keyword),
        _ => None,
    })
}

fn calls_macro(tokens: TokenStream) -> bool {
    let mut tokens = tokens.into_iter().peekable();

    while let Some(token) = tokens.next() {
        let found = match token {
            // the never type is never followed by a group
            TokenTree::Punct(punct) if punct.as_char() == '!' => {
                matches!(tokens.peek(), Some(TokenTree::Group(_)))
            }
            TokenTree::Group(group) => calls_macro(group.stream()),
            _ => false,
        };
        if found {
            return true;
        }
    }

    false
}

/// Collects every problem of one item, so that fixing it takes one round
#[derive(Default)]
struct Errors(Option<Error>);

impl Errors {
    fn push(&mut self, error: Error) {
        match &mut self.0 {
            Some(errors) => errors.combine(error),
            None => self.0 = Some(error),
        }
    }

    fn with(mut self, error: Error) -> Error {
        match self.0.take() {
            Some(mut errors) => {
                errors.combine(error);
                errors
            }
            None => error,
        }
    }

    fn finish(self) -> Result<()> {
        self.0.map_or(Ok(()), Err)
    }
}
