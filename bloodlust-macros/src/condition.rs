//! Closed expression language shared by entry checks, exit checks and proof inputs

use std::collections::{BTreeMap, btree_map::Entry};

use proc_macro2::{Delimiter, Group, Ident, Span, TokenStream, TokenTree};
use quote::{ToTokens, format_ident, quote, quote_spanned};
use syn::{
    BinOp, Error, Expr, FnArg, Lit, Pat, Result, ReturnType, Signature, Type, UnOp, ext::IdentExt,
    spanned::Spanned,
};

use crate::{
    function::{Function, fits_binding},
    policy::PanicMode,
};

mod witness;

// a macro_rules expression can have invisible parentheses that change precedence
fn normalized(tokens: TokenStream) -> String {
    fn visible(tokens: TokenStream) -> TokenStream {
        tokens
            .into_iter()
            .map(|token| match token {
                TokenTree::Group(g) => {
                    let delimiter = match g.delimiter() {
                        Delimiter::None => Delimiter::Parenthesis,
                        d => d,
                    };
                    TokenTree::Group(Group::new(delimiter, visible(g.stream())))
                }
                token => token,
            })
            .collect()
    }
    visible(tokens)
        .to_string()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(" :: ", "::")
        .replace(" . ", ".")
}

#[derive(Debug, Default)]
pub struct Conditions {
    pub requires: Option<TokenStream>,
    pub ensures: Option<TokenStream>,
}

impl Conditions {
    pub fn is_empty(&self) -> bool {
        self.requires.is_none() && self.ensures.is_none()
    }
}

/// Only these names can become types in a predicate
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scalar {
    Bool,
    Int(&'static str),
    Literal,
}

impl Scalar {
    fn parse(name: &str) -> Option<Self> {
        const INTS: [&str; 12] = [
            "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize",
        ];
        match name {
            "bool" => Some(Self::Bool),
            _ => INTS.into_iter().find(|n| *n == name).map(Self::Int),
        }
    }

    fn primitive(self) -> TokenStream {
        let name = match self {
            Self::Bool => "bool",
            Self::Int(name) => name,
            Self::Literal => "i32",
        };
        // generated paths must not trigger lints on the user’s parameter or literal
        let span = Span::mixed_site();
        let name = Ident::new(name, span);
        quote_spanned!(span=> __bloodlust_std::primitive::#name)
    }

    fn common(self, other: Self, span: Span) -> Result<Self> {
        match (self, other) {
            (a, b) if a == b => Ok(a),
            (Self::Literal, n @ Self::Int(_)) | (n @ Self::Int(_), Self::Literal) => Ok(n),
            _ => Err(Error::new(
                span,
                "use operands of the same primitive type or widen one with `u32::from(n)`",
            )),
        }
    }
}

// a macro's type fragment can introduce a group at any depth, including behind a reference
fn ungroup(ty: &Type) -> &Type {
    match ty {
        Type::Group(g) => ungroup(&g.elem),
        Type::Paren(p) => ungroup(&p.elem),
        _ => ty,
    }
}

fn scalar(ty: &Type) -> Option<Scalar> {
    let Type::Path(path) = ty else { return None };
    Scalar::parse(&path.path.get_ident()?.to_string())
}

struct Argument<'a> {
    position: usize,
    name: &'a Ident,
    ty: &'a Type,
    snapshot: Ident,
}

struct Scope<'a> {
    args: BTreeMap<String, Argument<'a>>,
    snapshots: BTreeMap<String, TokenStream>,
    result: Option<(String, &'a Type)>,
}

const INPUT: &str = "use a named integer or bool parameter, or `slice.len()` on a shared slice";

impl<'a> Scope<'a> {
    fn new(sig: &'a Signature, post: bool) -> Result<Self> {
        if let Some(token) = &sig.constness {
            return Err(Error::new_spanned(
                token,
                "remove `const` to run contract conditions",
            ));
        }
        let mut args = BTreeMap::new();
        for (i, arg) in sig.inputs.iter().enumerate() {
            let arg = match arg {
                FnArg::Receiver(r) if r.reference.is_some() => continue,
                FnArg::Receiver(r) => {
                    return Err(Error::new_spanned(
                        r,
                        "use `&self` or `&mut self` with conditions",
                    ));
                }
                FnArg::Typed(arg) => arg,
            };
            let Pat::Ident(pat) = &*arg.pat else {
                return Err(Error::new_spanned(&arg.pat, INPUT));
            };
            if pat.by_ref.is_some() || pat.subpat.is_some() || !arg.attrs.is_empty() {
                return Err(Error::new_spanned(arg, INPUT));
            }
            // a closure can move just one field of an owned argument and reorder drops
            let ty = ungroup(&arg.ty);
            if post && !matches!(ty, Type::Reference(_)) && scalar(ty).is_none() {
                return Err(Error::new_spanned(
                    &arg.ty,
                    "with `ensures`, borrow this parameter or pass a primitive integer or bool",
                ));
            }
            let name = &pat.ident;
            let snapshot = format_ident!("__bloodlust_entry_{i}", span = Span::mixed_site());
            // macro hygiene can distinguish parameters that the condition text cannot
            let Entry::Vacant(slot) = args.entry(name.unraw().to_string()) else {
                return Err(Error::new_spanned(
                    name,
                    "repeated parameter name, give each parameter a distinct name for conditions",
                ));
            };
            slot.insert(Argument {
                position: i,
                name,
                ty,
                snapshot,
            });
        }
        Ok(Self {
            args,
            snapshots: BTreeMap::new(),
            result: None,
        })
    }

    fn read(&mut self, name: &Ident, length: bool) -> Result<Term> {
        let span = name.span();
        let key = name.unraw().to_string();
        if let Some((result, ty)) = &self.result
            && &key == result
        {
            if !length && let Some(ty) = scalar(ty) {
                return Ok(Term {
                    ty,
                    span,
                    kind: Node::Value(quote_spanned!(Span::mixed_site()=> __bloodlust_out)),
                });
            }
            return Err(Error::new(
                span,
                "compare an integer or bool result, or test a Result with `is_ok()` or `is_err()`",
            ));
        }
        let Argument {
            name, ty, snapshot, ..
        } = self.args.get(&key).ok_or_else(|| Error::new(span, INPUT))?;
        let (ty, value) = if length {
            if !matches!(ty, Type::Reference(r) if r.mutability.is_none() && matches!(ungroup(&r.elem), Type::Slice(_)))
            {
                return Err(Error::new(span, INPUT));
            }
            (
                Scalar::Int("usize"),
                quote_spanned!(Span::mixed_site()=> <[_]>::len(#name)),
            )
        } else {
            (
                scalar(ty).ok_or_else(|| Error::new(span, INPUT))?,
                quote!(#name),
            )
        };
        // an assignment to an absolute primitive rejects even a local type named u32
        let primitive = ty.primitive();
        self.snapshots.insert(
            key,
            quote_spanned!(span=> let #snapshot: #primitive = #value;),
        );
        Ok(Term {
            ty,
            span,
            kind: Node::Value(quote!(#snapshot)),
        })
    }

    fn predicate(&mut self, expr: &Expr) -> Result<Term> {
        let term = self.parse(expr)?;
        if term.ty != Scalar::Bool {
            return Err(Error::new_spanned(
                expr,
                "write a boolean condition, for example `n <= 4096`",
            ));
        }
        Ok(term)
    }

    fn parse(&mut self, expr: &Expr) -> Result<Term> {
        let span = expr.span();
        let unsupported = || {
            Error::new_spanned(
                expr,
                "use integer arithmetic, comparisons, boolean logic, `slice.len()` or a lossless conversion such as `u32::from(n)`",
            )
        };
        let (ty, kind) = match expr {
            Expr::Paren(e) if e.attrs.is_empty() => return self.parse(&e.expr),
            Expr::Group(e) if e.attrs.is_empty() => return self.parse(&e.expr),
            Expr::Path(p) if p.attrs.is_empty() => {
                return self.read(p.path.get_ident().ok_or_else(unsupported)?, false);
            }
            Expr::Lit(l) if l.attrs.is_empty() => match &l.lit {
                Lit::Bool(_) => (Scalar::Bool, Node::Value(quote!(#l))),
                Lit::Int(n) => {
                    let ty = if n.suffix().is_empty() {
                        Scalar::Literal
                    } else {
                        Scalar::parse(n.suffix())
                            .filter(|t| *t != Scalar::Bool)
                            .ok_or_else(unsupported)?
                    };
                    (ty, Node::Integer(n.base10_parse()?))
                }
                _ => return Err(unsupported()),
            },
            Expr::MethodCall(m)
                if m.attrs.is_empty() && m.args.is_empty() && m.turbofish.is_none() =>
            {
                let Expr::Path(p) = &*m.receiver else {
                    return Err(unsupported());
                };
                let name = p
                    .path
                    .get_ident()
                    .filter(|_| p.attrs.is_empty())
                    .ok_or_else(unsupported)?;
                if m.method == "len" {
                    return self.read(name, true);
                }
                if !matches!(&self.result, Some((result,_)) if name.unraw() == result.as_str()) {
                    return Err(unsupported());
                }
                // a by-value pattern cannot call Deref on a user-defined wrapper
                let variant = match m.method.to_string().as_str() {
                    "is_ok" => quote!(__bloodlust_std::result::Result::Ok(_)),
                    "is_err" => quote!(__bloodlust_std::result::Result::Err(_)),
                    "is_some" => quote!(__bloodlust_std::option::Option::Some(_)),
                    "is_none" => quote!(__bloodlust_std::option::Option::None),
                    _ => return Err(unsupported()),
                };
                (
                    Scalar::Bool,
                    Node::Value(
                        quote_spanned!(Span::mixed_site()=> __bloodlust_std::matches!(__bloodlust_result,#variant)),
                    ),
                )
            }
            Expr::Call(c) if c.attrs.is_empty() && c.args.len() == 1 => {
                let Expr::Path(p) = &*c.func else {
                    return Err(unsupported());
                };
                let path = &p.path;
                if !p.attrs.is_empty()
                    || p.qself.is_some()
                    || path.leading_colon.is_some()
                    || path.segments.len() != 2
                    || path.segments[1].ident != "from"
                    || path.segments.iter().any(|s| !s.arguments.is_empty())
                {
                    return Err(unsupported());
                }
                let ty =
                    Scalar::parse(&path.segments[0].ident.to_string()).ok_or_else(unsupported)?;
                let value = self.parse(&c.args[0])?;
                if value.ty == Scalar::Literal {
                    return Err(Error::new_spanned(
                        &c.args[0],
                        "give the input a type, for example `7u16`",
                    ));
                }
                (ty, Node::From(Box::new(value)))
            }
            Expr::Unary(u) if u.attrs.is_empty() => {
                let value = self.parse(&u.expr)?;
                match u.op {
                    UnOp::Not(_) if value.ty == Scalar::Bool => {
                        (Scalar::Bool, Node::Not(Box::new(value)))
                    }
                    UnOp::Neg(_) if value.ty != Scalar::Bool => {
                        (value.ty, Node::Negate(Box::new(value)))
                    }
                    _ => return Err(unsupported()),
                }
            }
            Expr::Binary(b) if b.attrs.is_empty() => {
                let left = self.parse(&b.left)?;
                let right = self.parse(&b.right)?;
                let ty = left.ty.common(right.ty, b.op.span())?;
                let (left, right) = (Box::new(left), Box::new(right));
                match b.op {
                    BinOp::And(_) | BinOp::Or(_) if ty == Scalar::Bool => (
                        Scalar::Bool,
                        Node::Binary(ty, left, b.op.to_token_stream(), right),
                    ),
                    BinOp::Eq(_)
                    | BinOp::Ne(_)
                    | BinOp::Lt(_)
                    | BinOp::Le(_)
                    | BinOp::Ge(_)
                    | BinOp::Gt(_) => (
                        Scalar::Bool,
                        Node::Binary(ty, left, b.op.to_token_stream(), right),
                    ),
                    _ if ty != Scalar::Bool => {
                        let method = match b.op {
                            BinOp::Add(_) => "checked_add",
                            BinOp::Sub(_) => "checked_sub",
                            BinOp::Mul(_) => "checked_mul",
                            BinOp::Div(_) => "checked_div",
                            BinOp::Rem(_) => "checked_rem",
                            _ => return Err(unsupported()),
                        };
                        (ty, Node::Arithmetic(method, left, right))
                    }
                    _ => return Err(unsupported()),
                }
            }
            _ => return Err(unsupported()),
        };
        Ok(Term { ty, span, kind })
    }
}

struct Term {
    ty: Scalar,
    span: Span,
    kind: Node,
}

enum Node {
    Value(TokenStream),
    Integer(u128),
    Not(Box<Term>),
    From(Box<Term>),
    Binary(Scalar, Box<Term>, TokenStream, Box<Term>),
    Negate(Box<Term>),
    Arithmetic(&'static str, Box<Term>, Box<Term>),
}

#[derive(Clone, Copy)]
enum Evaluation {
    Guard,
    Constant,
}

impl Term {
    fn predicate(&self, mode: Evaluation) -> TokenStream {
        let code = self.emit(Scalar::Bool, mode);
        if self.checked() {
            quote_spanned!(Span::mixed_site()=> 'bloodlust_condition: { #code })
        } else {
            code
        }
    }

    fn checked(&self) -> bool {
        match &self.kind {
            Node::Value(_) | Node::Integer(_) => false,
            Node::Not(a) | Node::From(a) => a.checked(),
            Node::Binary(_, a, _, b) => a.checked() || b.checked(),
            Node::Negate(_) | Node::Arithmetic(..) => true,
        }
    }

    fn emit(&self, expected: Scalar, mode: Evaluation) -> TokenStream {
        let span = self.span;
        match &self.kind {
            Node::Value(value) => quote!(#value),
            Node::Integer(n) => {
                // the consumer can disable overflowing_literals, and usize has the target width
                let ty = expected.primitive();
                let wide = Scalar::Int("u128").primitive();
                quote_spanned!(span=> const {
                    __bloodlust_std::assert!(#n <= #ty::MAX as #wide,
                        "condition literal out of range, use a wider type");
                    #n as #ty
                })
            }
            Node::Not(a) => {
                let a = a.emit(Scalar::Bool, mode);
                quote!(!(#a))
            }
            Node::From(a) => {
                let to = self.ty.primitive();
                let from = a.ty.primitive();
                let a = a.emit(a.ty, mode);
                // the guard requires the lossless primitive From implementation.
                // Its cast has the same value and can run in a constant
                match mode {
                    Evaluation::Guard => {
                        quote_spanned!(Span::mixed_site()=> <#to as __bloodlust_std::convert::From<#from>>::from(#a))
                    }
                    Evaluation::Constant => quote!(((#a) as #to)),
                }
            }
            Node::Binary(ty, a, op, b) => {
                let a = a.emit(*ty, mode);
                let b = b.emit(*ty, mode);
                quote!((#a #op #b))
            }
            Node::Negate(a) => {
                let ty = expected.primitive();
                // the magnitude of MIN is one greater than MAX. Check it before narrowing
                // and apply the sign in the same constant, even for a target-sized isize
                if let Node::Integer(n) = a.kind
                    && !matches!(expected, Scalar::Int(name) if name.starts_with('u'))
                {
                    let wide = Scalar::Int("u128").primitive();
                    return quote_spanned!(span=> const {
                        __bloodlust_std::assert!(#n <= #ty::MAX as #wide + 1,
                            "condition literal out of range, use a wider type");
                        (#n as #ty).wrapping_neg()
                    });
                }
                let a = a.emit(expected, mode);
                checked(quote!(#ty::checked_neg(#a)))
            }
            Node::Arithmetic(method, a, b) => {
                let ty = expected.primitive();
                let method = Ident::new(method, span);
                let a = a.emit(expected, mode);
                let b = b.emit(expected, mode);
                checked(quote!(#ty::#method(#a, #b)))
            }
        }
    }
}

// overflow makes the whole predicate false, even below ! or on the left of ||
fn checked(operation: TokenStream) -> TokenStream {
    quote_spanned!(Span::mixed_site()=> (match #operation {
        __bloodlust_std::option::Option::Some(__bloodlust_value) => __bloodlust_value,
        __bloodlust_std::option::Option::None => break 'bloodlust_condition false,
    }))
}

/// The normalized expressions are also the identities carried by the marker
pub struct Guards {
    pub requires: Option<String>,
    pub ensures: Option<String>,
    pub helper: TokenStream,
    pub body: TokenStream,
}

impl Conditions {
    pub fn expand(
        &self,
        function: &Function<'_>,
        helper: Option<Ident>,
        panic: Option<PanicMode>,
        tool: Option<&Ident>,
    ) -> Result<Guards> {
        let sig = &function.signature;
        let span = Span::mixed_site();
        let unit: Type = syn::parse_quote!(());
        let mut scope = Scope::new(sig, self.ensures.is_some())?;
        let mut pre = TokenStream::new();
        let mut definition = TokenStream::new();
        let requires = if let Some(tokens) = &self.requires {
            let expr: Expr = syn::parse2(tokens.clone())?;
            let term = scope.predicate(&expr)?;
            let predicate = term.predicate(Evaluation::Guard);
            let text = normalized(expr.to_token_stream());
            let message = format!("bloodlust: {} requires({text})", sig.ident);
            pre = if panic == Some(PanicMode::IfValid) {
                let input = tool.map(|tool| witness::search(tool, &scope, &term, sig.inputs.len()));
                // each cold path references its own retained static. The different relocation
                // keeps the compiler and linker from folding equal failures together without
                // introducing any mutable state or atomic operation
                quote_spanned!(span=>
                    if !(#predicate) {
                        #[cold] #[inline(never)] #[track_caller]
                        fn __bloodlust_invalid() -> ! {
                            #input
                            #[used]
                            static FAILED: __bloodlust_std::primitive::u8 = 0;
                            __bloodlust_std::hint::black_box(&FAILED);
                            __bloodlust_std::panic!(#message)
                        }
                        __bloodlust_invalid()
                    }
                )
            } else {
                quote_spanned!(span=> __bloodlust_std::assert!(#predicate,#message);)
            };
            if let Some(name) = helper {
                // the crate may import std under another name. Each slice only needs a
                // length, so its element type can be independent of the original generics
                let mut elements = Vec::new();
                let params = sig
                    .inputs
                    .iter()
                    .filter_map(|arg| {
                        let FnArg::Typed(p) = arg else { return None };
                        let Pat::Ident(pat) = &*p.pat else {
                            return None;
                        };
                        let id = &pat.ident;
                        if !scope.snapshots.contains_key(&id.unraw().to_string()) {
                            return None;
                        }
                        let ty = match ungroup(&p.ty) {
                            Type::Reference(_) => {
                                let element = format_ident!(
                                    "__BloodlustElement{}",
                                    elements.len(),
                                    span = span
                                );
                                elements.push(element.clone());
                                quote!(&[#element])
                            }
                            ty => quote!(#ty),
                        };
                        Some(quote!(#id: #ty))
                    })
                    .collect::<Vec<_>>();
                let generics = (!elements.is_empty()).then(|| quote!(<#(#elements),*>));
                let snapshots = scope.snapshots.values();
                definition = quote_spanned!(span=>
                    fn #name #generics(#(#params),*) -> ::core::primitive::bool {
                        extern crate std as __bloodlust_std;
                        #(#snapshots)*
                        #predicate
                    }
                );
            }
            Some(text)
        } else {
            if let Some(name) = helper {
                return Err(Error::new_spanned(
                    name,
                    "add `requires(...)` to generate a predicate",
                ));
            }
            None
        };
        let block = &function.body.block;
        let (ensures, body) = if let Some(tokens) = &self.ensures {
            if let Some(attr) = function
                .attributes
                .iter()
                .find(|a| a.path().is_ident("track_caller"))
            {
                return Err(Error::new_spanned(
                    attr,
                    "a closure cannot forward the tracked caller, put `ensures` on an untracked helper",
                ));
            }
            let closure: syn::ExprClosure = syn::parse2(tokens.clone())?;
            let invalid = || {
                Error::new_spanned(
                    &closure,
                    "write `ensures(|result| result == n)` with one new name",
                )
            };
            if !closure.attrs.is_empty()
                || closure.lifetimes.is_some()
                || closure.constness.is_some()
                || closure.movability.is_some()
                || closure.asyncness.is_some()
                || closure.capture.is_some()
                || closure.inputs.len() != 1
                || !matches!(closure.output, ReturnType::Default)
            {
                return Err(invalid());
            }
            let output = match &sig.output {
                ReturnType::Default => &unit,
                ReturnType::Type(_, ty)
                    if fits_binding(ty)
                        && !matches!(ungroup(ty), Type::Reference(_) | Type::Never(_)) =>
                {
                    ungroup(ty)
                }
                _ => {
                    return Err(Error::new_spanned(
                        &sig.output,
                        "use a named, owned Copy result with `ensures`",
                    ));
                }
            };
            match &closure.inputs[0] {
                Pat::Ident(p)
                    if p.attrs.is_empty()
                        && p.by_ref.is_none()
                        && p.mutability.is_none()
                        && p.subpat.is_none()
                        && !scope.args.contains_key(&p.ident.unraw().to_string()) =>
                {
                    scope.result = Some((p.ident.unraw().to_string(), output));
                }
                Pat::Wild(p) if p.attrs.is_empty() => {}
                _ => return Err(invalid()),
            }
            let predicate = scope.predicate(&closure.body)?.predicate(Evaluation::Guard);
            let text = normalized(closure.to_token_stream());
            let message = format!("bloodlust: {} ensures({text})", sig.ident);
            let result = scalar(output).map(|ty| {
                let primitive = ty.primitive();
                quote_spanned!(span=> let __bloodlust_out: #primitive = __bloodlust_result;)
            });
            // even a parameter absent from the predicate must not hide ownership behind a primitive name
            let inputs = scope.args.values().filter_map(|arg| {
                let name = arg.name;
                let ty = scalar(arg.ty)?.primitive();
                Some(quote_spanned!(span=> let _: #ty = #name;))
            });
            let body = quote_spanned!(span=>
                #(#inputs)*
                let __bloodlust_result = (|| -> #output #block)();
                {
                    fn __bloodlust_copy<T: __bloodlust_std::marker::Copy>(_: &T) {}
                    __bloodlust_copy(&__bloodlust_result);
                }
                #result
                __bloodlust_std::assert!(#predicate,#message);
                __bloodlust_result
            );
            (Some(text), body)
        } else {
            (None, quote!(#block))
        };
        let entry = scope.snapshots.values();
        Ok(Guards {
            requires,
            ensures,
            helper: definition,
            // use the local std import for primitives and operators inside the guards
            body: if self.ensures.is_some() {
                quote!(extern crate std as __bloodlust_std; #(#entry)* #pre #body)
            } else {
                // body items shadow parameters throughout their block. A match arm keeps the
                // original braces and their edition's drop order without an unused_braces lint
                quote!(match { extern crate std as __bloodlust_std; #(#entry)* #pre } { () => #body })
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::normalized;
    use proc_macro2::{Delimiter, Group, TokenTree};
    use quote::quote;

    #[test]
    fn invisible_group_keeps_its_precedence_in_the_inventory() {
        let sum = TokenTree::Group(Group::new(Delimiter::None, quote!(n + 1)));
        let grouped = normalized(quote!(#sum * 2 < 9));
        assert_eq!(grouped, normalized(quote!((n + 1) * 2 < 9)));
        assert_ne!(grouped, normalized(quote!(n + 1 * 2 < 9)));
    }
}
