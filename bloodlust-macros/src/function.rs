//! The annotated item, restricted to functions that a contract can cover

use proc_macro2::{Delimiter, Group, Span, TokenStream, TokenTree};
use quote::{ToTokens, quote, quote_spanned};
use syn::{
    Attribute, Error, FnArg, GenericParam, LitStr, Path, Result, Signature, Token, Type,
    Visibility,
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

/// A synchronous, safe function with the Rust ABI and a body
///
/// The body stays unparsed, because its syntax belongs to the compiler and not to this crate
pub struct Function<'a> {
    pub attributes: &'a [Attribute],
    pub visibility: Visibility,
    pub signature: Signature,
    pub body: Body,
}

impl Function<'_> {
    /// Requires that every call runs the same body, as far as the signature shows it
    ///
    /// `clause` starts the message
    pub fn require_one_body(&self, clause: &str) -> Result<()> {
        let generic = format!(
            "{clause} needs a function with one body, and each type gets its own. \
             Move it to a function that calls this one with concrete types"
        );

        let generics = &self.signature.generics;
        let parameter = generics
            .params
            .iter()
            .find(|parameter| !matches!(parameter, GenericParam::Lifetime(_)));
        if let Some(parameter) = parameter {
            return Err(Error::new_spanned(parameter, generic));
        }
        // in an argument it is a type parameter without a name
        let argument = self.signature.inputs.iter().find_map(|input| match input {
            FnArg::Typed(input) => find_keyword(input.ty.to_token_stream(), "impl"),
            FnArg::Receiver(_) => None,
        });

        argument.map_or(Ok(()), |span| Err(Error::new(span, generic)))
    }

    /// Rebuilds the function around new statements, with a note that it has its contract
    pub fn with_statements(&self, statements: &TokenStream) -> TokenStream {
        let Self {
            attributes,
            visibility,
            signature,
            body,
        } = self;
        let attributes = attributes
            .iter()
            .filter(|a| !a.path().is_ident("requires_fn"));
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

impl<'a> TryFrom<&'a Item> for Function<'a> {
    type Error = Error;

    fn try_from(item: &'a Item) -> Result<Self> {
        let mut errors = Errors::default();
        if let Some(other) = item
            .attributes
            .iter()
            .find(|attribute| is_contract(attribute.path()))
        {
            errors.push(Error::new_spanned(other, MULTIPLE_CONTRACTS));
        } else if has_note(item.rest.clone()) {
            errors.push(Error::new(Span::call_site(), MULTIPLE_CONTRACTS));
        }

        let parse = |input: ParseStream<'_>| {
            let visibility = input.parse()?;
            if !starts_function(input) {
                return Err(Error::new(
                    input.span(),
                    "a contract needs a function, move it to the function it describes",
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
                    attributes: &item.attributes,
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

/// Statement that every expansion leaves in the body, so that a second contract finds the first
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
    let mut expected = None;
    let mut pending = vec![tokens];

    while let Some(tokens) = pending.pop() {
        let tokens: Vec<_> = tokens.into_iter().collect();
        for (index, token) in tokens.iter().enumerate() {
            // only a # or an invisible group around it can start the note
            match token {
                TokenTree::Punct(punct) if punct.as_char() == '#' => {}
                TokenTree::Group(group) if group.delimiter() == Delimiter::None => {}
                _ => continue,
            }

            let pattern = expected.get_or_insert_with(|| {
                note()
                    .into_iter()
                    .map(|token| compact(&token))
                    .collect::<Vec<_>>()
            });
            if let Some(window) = tokens.get(index..index + pattern.len())
                && window
                    .iter()
                    .zip(pattern.iter())
                    .all(|(token, part)| compact(token) == *part)
            {
                return true;
            }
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
        && path.segments[1].ident == "v2";

    is_marker
        || path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "contract")
}

fn reject_unsupported(signature: &Signature, errors: &mut Errors) {
    if let Some(token) = &signature.asyncness {
        errors.push(Error::new_spanned(
            token,
            "an `async fn` can suspend or be cancelled outside the contract, annotate a synchronous function it calls",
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

    if let Some(variadic) = &signature.variadic {
        errors.push(Error::new_spanned(
            variadic,
            "a contract cannot cover a variadic function, annotate a Rust function that calls it",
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

#[cfg(test)]
mod tests {
    use proc_macro2::{Delimiter, Group, TokenTree};

    use super::{has_note, note};

    #[test]
    fn an_invisible_group_can_wrap_the_attribute_sign() {
        let mut tokens = note().into_iter();
        let sign = tokens.next().unwrap();
        let group = Group::new(Delimiter::None, sign.into());
        let wrapped = std::iter::once(TokenTree::Group(group))
            .chain(tokens)
            .collect();
        assert!(has_note(wrapped));
    }
}
