//! Expansion of a contract with an optional guard and checker marker

use std::{
    env,
    ffi::{OsStr, OsString},
};

use proc_macro_crate::{FoundCrate, crate_name};
use proc_macro2::{Ident, Literal, Span, TokenStream};
use quote::{quote, quote_spanned};
use syn::{Error, Result, ReturnType};

use crate::{
    condition::Guards,
    function::{Body, Function, Item, fits_binding},
    policy::{Allocation, AllocationClause, Budget, PanicMode, Policy},
};

/// Whether the checker asked for marker attributes
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Markers {
    Emit,
    Omit,
}

impl Markers {
    /// Reads the request from the environment of the compiler process
    pub fn from_environment() -> Self {
        env::var_os("BLOODLUST_EMIT_MARKERS").into()
    }
}

impl From<Option<OsString>> for Markers {
    fn from(value: Option<OsString>) -> Self {
        // any other value must leave an ordinary build without a marker
        if value.as_deref() == Some(OsStr::new("1")) {
            Self::Emit
        } else {
            Self::Omit
        }
    }
}

/// Finds the name that the calling crate gave to `bloodlust`, and writes its path at `span`
pub fn runtime_crate(span: Span) -> Result<TokenStream> {
    let name = match crate_name("bloodlust") {
        // integration tests and examples get this answer too, and they need the extern name
        Ok(FoundCrate::Itself) => "bloodlust".to_owned(),
        Ok(FoundCrate::Name(name)) => name,
        Err(error) => {
            return Err(Error::new(
                Span::call_site(),
                format!(
                    "a `runtime` limit needs `bloodlust` as a direct dependency, \
                     a contract for the checker alone does not: {error}"
                ),
            ));
        }
    };
    let name = Ident::new(&name, span);

    Ok(quote_spanned!(span=> ::#name))
}

/// Expands one contract, and keeps the item next to the errors when it is rejected
pub fn contract(
    args: TokenStream,
    item: TokenStream,
    markers: Markers,
    runtime_crate: impl FnOnce(Span) -> Result<TokenStream>,
) -> TokenStream {
    let policy = syn::parse2::<Policy>(args);
    let parsed = match syn::parse2::<Item>(item.clone()) {
        Ok(parsed) => parsed,
        Err(error) => return reject(&error, &item),
    };

    let expansion = match (policy, Function::try_from(&parsed)) {
        (Ok(policy), Ok(function)) => (|| {
            if policy.stack.is_some() {
                function.require_one_body("a stack limit")?;
            } else if policy.no_panic.is_some() {
                function.require_one_body("`no_panic`")?;
            }
            let mut helper = None;
            for attr in function
                .attributes
                .iter()
                .filter(|a| a.path().is_ident("requires_fn"))
            {
                if helper.replace(attr.parse_args()?).is_some() {
                    return Err(Error::new_spanned(attr, "keep one `#[requires_fn(name)]`"));
                }
            }
            let tool = (markers == Markers::Emit).then(marker_tool).transpose()?;
            let guards = if policy.conditions.is_empty() && helper.is_none() {
                None
            } else {
                Some(
                    policy
                        .conditions
                        .expand(&function, helper, policy.no_panic, tool.as_ref())?,
                )
            };
            // only an exit check moves the body into a separate, untracked frame
            let track = guards
                .as_ref()
                .and_then(|g| g.ensures.as_ref())
                .map(|_| quote!(#[track_caller]));
            let helper = guards.as_ref().map(|g| &g.helper);
            instrument(policy.allocation, &function, guards.as_ref(), runtime_crate).map(
                |function| {
                    let marker = tool.map(|tool| marker(&policy, guards.as_ref(), tool));
                    quote!(#marker #track #function #helper)
                },
            )
        })(),
        (Err(mut error), Err(other)) => {
            error.combine(other);
            Err(error)
        }
        (Err(error), Ok(_)) | (Ok(_), Err(error)) => Err(error),
    };

    // callers of a rejected function should not report that it is missing
    expansion.unwrap_or_else(|error| reject(&error, &parsed.into_uncontracted()))
}

fn reject(error: &Error, item: &TokenStream) -> TokenStream {
    let error = error.to_compile_error();

    quote!(#error #item)
}

/// Adds the budget guard, or keeps the original statements when there is no budget
///
/// Only the runtime knows its features, so every guarded clause asks it for a guard
fn instrument(
    clause: Option<AllocationClause>,
    function: &Function<'_>,
    guards: Option<&Guards>,
    runtime_crate: impl FnOnce(Span) -> Result<TokenStream>,
) -> Result<TokenStream> {
    // hides both locals from the body while other names still resolve at the call
    let span = Span::mixed_site();
    let (limits, location) = match clause.map(|clause| (clause.allocation, clause.span)) {
        None | Some((Allocation::None | Allocation::Requests(_), _)) => {
            return Ok(match guards {
                Some(g) => function.with_statements(&g.body),
                None => function.with_statements(&function.body.statements()),
            });
        }
        Some((Allocation::GuardedNone, location)) => (quote_spanned!(span=> NONE), location),
        Some((Allocation::Guarded(budget), location)) => {
            let allocations = budget.allocations().map(Literal::u64_unsuffixed);
            let bytes = budget.bytes().map(Literal::u64_unsuffixed);
            let limits = match budget {
                Budget::Allocations(_) => quote_spanned!(span=> requests(#allocations)),
                Budget::Bytes(_) => quote_spanned!(span=> bytes(#bytes)),
                Budget::Both { .. } => quote_spanned!(span=> both(#allocations, #bytes)),
            };
            (limits, location)
        }
    };

    let Function {
        signature,
        body: Body { block, .. },
        ..
    } = function;
    if let Some(token) = &signature.constness {
        return Err(Error::new_spanned(
            token,
            "a `const fn` cannot run a guard, remove `runtime` or `const`",
        ));
    }
    // hygiene of the definition site keeps the path global even in an edition 2015 crate
    let at_clause = span.located_at(location);
    let runtime = runtime_crate(at_clause)?;
    let name = signature.ident.to_string();
    let annotation = match &signature.output {
        ReturnType::Default => quote_spanned!(span=> : ()),
        ReturnType::Type(_, output) if fits_binding(output) => quote_spanned!(span=> : #output),
        ReturnType::Type(..) => TokenStream::new(),
    };

    let guard = quote_spanned! {at_clause=>
        #runtime::__private::guard!(
            #limits,
            ::core::concat!(::core::module_path!(), "::", #name)
        )
    };

    // the binding drops temporaries of an edition 2021 tail expression inside the window, and the
    // lint would blame the user for the generated tail of a body that never returns
    let block = match guards {
        Some(g) => {
            let body = &g.body;
            quote!({#body})
        }
        None => quote!(#block),
    };
    let guarded = quote_spanned! {span=>
        let __bloodlust_guard = #guard;
        let __bloodlust_result #annotation = #block;
        #[allow(unreachable_code)]
        __bloodlust_result
    };

    Ok(function.with_statements(&guarded))
}

fn marker_tool() -> Result<Ident> {
    let span = Span::mixed_site();
    let mut tool = match env::var("BLOODLUST_MARKER_TOOL") {
        Ok(name) => syn::parse_str::<Ident>(&name)?,
        Err(env::VarError::NotPresent) => Ident::new("bloodlust_check", span),
        Err(env::VarError::NotUnicode(_)) => {
            return Err(Error::new(span, "invalid marker tool name"));
        }
    };
    tool.set_span(span);
    Ok(tool)
}

/// Describes the contract to the checker in marker schema 2
fn marker(policy: &Policy, guards: Option<&Guards>, tool: Ident) -> TokenStream {
    let span = Span::mixed_site();
    let services = policy
        .services
        .iter()
        .flatten()
        .map(|service| Ident::new(service.name(), span));
    let effects = if policy.services.is_some() {
        quote!(effects(#(#services),*))
    } else {
        quote!(run_time_only)
    };
    // the kinds without a suffix had a guard before 0.6 and keep that meaning
    let (kind, budget) = match policy.allocation.map(|clause| clause.allocation) {
        None => ("unlimited", None),
        Some(Allocation::None) => ("none-static-only", None),
        Some(Allocation::Requests(limit)) => {
            ("limited-static-only", Some(Budget::Allocations(limit)))
        }
        Some(Allocation::GuardedNone) => ("none", None),
        Some(Allocation::Guarded(budget)) => ("limited", Some(budget)),
    };
    let allocations = budget.and_then(Budget::allocations).map(|limit| {
        let limit = Literal::u64_unsuffixed(limit);
        quote_spanned!(span=> , allocations = #limit)
    });
    let copies = policy.copies.map(|limit| {
        let limit = Literal::u64_unsuffixed(limit);
        quote_spanned!(span=> copies = #limit)
    });
    let steps = policy.steps.then(|| quote_spanned!(span=> steps));
    let no_block = policy.no_block.then(|| quote_spanned!(span=> no_block));
    let deterministic = policy
        .deterministic
        .then(|| quote_spanned!(span=> deterministic));
    let stack = policy.stack.map(|limit| {
        let limit = Literal::u64_unsuffixed(limit);
        quote_spanned!(span=> stack = #limit)
    });
    let no_panic = policy.no_panic.map(|mode| match mode {
        PanicMode::Always => quote_spanned!(span=> no_panic),
        PanicMode::IfValid => quote_spanned!(span=> no_panic_if_valid),
    });
    let clauses = copies
        .into_iter()
        .chain(steps)
        .chain(no_block)
        .chain(deterministic)
        .chain(stack)
        .chain(no_panic)
        .chain(
            guards
                .and_then(|g| g.requires.as_ref())
                .map(|text| quote!(requires = #text)),
        )
        .chain(
            guards
                .and_then(|g| g.ensures.as_ref())
                .map(|text| quote!(ensures = #text)),
        );
    let bytes = budget.and_then(Budget::bytes).map(|limit| {
        let limit = Literal::u64_unsuffixed(limit);
        quote_spanned!(span=> , bytes = #limit)
    });

    quote_spanned! {span=>
        #[#tool::v2(
            schema = 2,
            #effects,
            alloc = #kind #allocations #bytes,
            clauses(#(#clauses),*)
        )]
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use proc_macro2::TokenStream;
    use quote::quote;

    use super::{Markers, contract};

    /// Contract arguments and the exact marker for each, shared with the end-to-end tests
    const GOLDEN: &str = include_str!("../../tests/ui/contract/marker-v2.golden");

    /// What every accepted contract leaves at the start of the body
    const NOTE: &str = "#[cfg(any())] const _: &str = \"bloodlust contract\";";

    /// Drops the spacing between tokens, which depends on how a stream was built
    fn compact(tokens: &TokenStream) -> String {
        tokens.to_string().split_whitespace().collect()
    }

    fn tokens(source: &str) -> TokenStream {
        source.parse().expect("test tokens are balanced")
    }

    fn expand(args: &str, item: &str, markers: Markers) -> String {
        compact(&contract(tokens(args), tokens(item), markers, |_| {
            Ok(quote!(::renamed))
        }))
    }

    #[track_caller]
    fn assert_expansion(args: &str, item: &str, expected: &str) {
        assert_eq!(
            expand(args, item, Markers::Omit),
            compact(&tokens(expected))
        );
    }

    #[test]
    fn conditions_refuse_ambiguous_inputs_and_exits() {
        for (item, cause) in [
            ("fn f((n, _): (u8, u8)) {}", "namedinteger"),
            ("const fn f() {}", "remove`const`"),
            ("fn f(self) {}", "use`&self`"),
            ("fn f(n: impl Copy) {}", "borrowthisparameter"),
            ("fn f() -> impl Copy {0}", "ownedCopyresult"),
            ("fn f() -> ! {loop{}}", "ownedCopyresult"),
            ("fn f(n: &u8) -> &u8 {n}", "ownedCopyresult"),
            ("fn f(n: &u8) -> (&u8) {n}", "ownedCopyresult"),
            ("#[track_caller] fn f() {}", "cannotforward"),
        ] {
            let expanded = expand("ensures(|_| true)", item, Markers::Omit);
            assert!(
                expanded.contains("compile_error!") && expanded.contains(cause),
                "{expanded}"
            );
        }
    }

    #[test]
    fn checker_only_contracts_add_just_the_note_without_looking_up_the_runtime() {
        let function = "#[inline] pub(crate) fn f<'a>(x: &'a u8) -> &'a u8";
        let item = tokens(&format!("{function} {{ #![allow(unused)] x }}"));
        let expected = tokens(&format!("{function} {{ #![allow(unused)] {NOTE} x }}"));
        for args in [
            "effects(clock, fs)",
            "effects(), no_alloc",
            "effects(), no_alloc(static)",
            "effects(), budget(allocations = 3)",
            "effects(), budget(stack = 64)",
            "effects(), no_panic",
        ] {
            let result = contract(tokens(args), item.clone(), Markers::Omit, |_| {
                panic!("static checking needs no runtime")
            });
            assert_eq!(compact(&result), compact(&expected));
        }
    }

    #[test]
    fn a_second_contract_finds_the_first_wherever_its_body_went() {
        let item = tokens("fn f() -> u8 { 1 }");
        let first = contract(tokens("effects()"), item, Markers::Omit, |_| {
            unreachable!("the contract has no budget")
        });
        let wrapped = [
            first.to_string(),
            format!("#[renamed(effects())] {first}"),
            format!("fn f() -> u8 {{ let g = || {{ {first} f() }}; g() }}"),
        ];
        for item in wrapped {
            let second = expand("effects(), no_alloc", &item, Markers::Emit);
            assert_eq!(second.matches("compile_error").count(), 1, "{second}");
            assert!(second.contains("multiplecontracts"), "{second}");
            assert!(!second.contains("bloodlust_check"), "{second}");
        }
    }

    #[test]
    fn text_and_dead_code_of_the_user_are_no_contract() {
        for body in [
            "\"#[cfg(any())] const _: &str = \\\"bloodlust contract\\\";\"",
            "#[cfg(any())] const _: &str = \"contract\"; 1",
            "const _: &str = \"bloodlust contract\"; 1",
        ] {
            assert_expansion(
                "effects()",
                &format!("fn f() {{ {body} }}"),
                &format!("fn f() {{ {NOTE} {body} }}"),
            );
        }
    }

    #[test]
    fn each_budget_selects_its_limits() {
        let cases = [
            ("no_alloc(runtime)", "NONE"),
            ("budget(allocations = 4, runtime)", "requests(4)"),
            ("budget(bytes = 4096, runtime)", "bytes(4096)"),
            (
                "budget(bytes = 4_096, allocations = 4, runtime)",
                "both(4, 4096)",
            ),
            ("budget(allocations = 0, bytes = 0, runtime)", "both(0, 0)"),
            (
                "budget(stack = 64, allocations = 4, runtime)",
                "requests(4)",
            ),
            (
                "budget(bytes = 18446744073709551615, runtime)",
                "bytes(18446744073709551615)",
            ),
        ];

        for (clause, limits) in cases {
            assert_expansion(
                &format!("effects(), {clause}"),
                "/// Draws\n#[must_use] pub fn draw(x: u8) -> u8 { #![allow(unused)] return x; }",
                &format!(
                    "/// Draws\n#[must_use] pub fn draw(x: u8) -> u8 {{
                        #![allow(unused)]
                        {NOTE}
                        let __bloodlust_guard = ::renamed::__private::guard!(
                            {limits},
                            ::core::concat!(::core::module_path!(), \"::\", \"draw\")
                        );
                        let __bloodlust_result: u8 = {{ return x; }};
                        #[allow(unreachable_code)]
                        __bloodlust_result
                    }}"
                ),
            );
        }
    }

    #[test]
    fn only_a_nameable_return_type_is_repeated() {
        let cases = [
            ("", ": ()"),
            ("-> !", ": !"),
            ("-> Result<Vec<u8>, !>", ": Result<Vec<u8>, !>"),
            ("-> impl Iterator<Item = u8>", ""),
            ("-> Result<(u8, impl Copy), String>", ""),
            ("-> Option<hidden![]>", ""),
        ];

        for (output, annotation) in cases {
            assert_expansion(
                "effects(), no_alloc(runtime)",
                &format!("fn f() {output} {{ body() }}"),
                &format!(
                    "fn f() {output} {{
                        {NOTE}
                        let __bloodlust_guard = ::renamed::__private::guard!(
                            NONE,
                            ::core::concat!(::core::module_path!(), \"::\", \"f\")
                        );
                        let __bloodlust_result {annotation} = {{ body() }};
                        #[allow(unreachable_code)]
                        __bloodlust_result
                    }}"
                ),
            );
        }
    }

    #[test]
    fn markers_match_the_golden_schema_and_change_nothing_else() {
        let cases: Vec<_> = GOLDEN
            .lines()
            .filter(|line| !line.starts_with("//"))
            .map(|line| line.split_once(" => ").expect("golden line has two sides"))
            .collect();
        assert_eq!(cases.len(), 31);

        for (args, marker) in cases {
            let item = "#[inline] fn f() -> u8 { 1 }";
            let body = expand(args, item, Markers::Omit);
            assert!(!body.contains("bloodlust_check"));

            let marker = compact(&tokens(marker));
            let emitted = expand(args, item, Markers::Emit);
            if args.contains("no_panic(if_valid)") {
                // the only extra item is a constant inside the cold path
                let (before, evidence) = emitted.split_once("#[bloodlust_check::witness]").unwrap();
                assert!(evidence.starts_with("const__BLOODLUST_INPUT:"));
                let (_, after) = evidence.split_once("#[used]").unwrap();
                assert_eq!(format!("{before}#[used]{after}"), marker + &body);
            } else {
                assert_eq!(emitted, marker + &body);
            }
        }
    }

    #[test]
    fn only_the_exact_value_requests_markers() {
        let request = |value: &str| Markers::from(Some(OsString::from(value)));

        assert_eq!(request("1"), Markers::Emit);
        assert_eq!(Markers::from(None), Markers::Omit);
        for value in ["", "0", "01", "1 ", "true"] {
            assert_eq!(request(value), Markers::Omit, "{value:?}");
        }
    }

    #[test]
    fn a_rejected_item_is_kept_without_contracts_or_markers() {
        let expansion = expand(
            "effects(), no_alloc",
            "#[inline] #[bloodlust::contract(effects())] async fn f() {}",
            Markers::Emit,
        );

        assert_eq!(expansion.matches("compile_error").count(), 2);
        assert!(expansion.ends_with(&compact(&tokens("#[inline] async fn f() {}"))));
        assert!(!expansion.contains("bloodlust_check"));
    }

    #[test]
    fn unsupported_items_name_their_problem() {
        let cases = [
            ("fn f();", "with a body"),
            ("fn f(x: u8, ...) {}", "variadic"),
            ("extern fn f() {}", "Rust ABI"),
            ("const X: fn() = f;", "needs a function"),
            ("unsafe impl Send for X {}", "needs a function"),
            ("extern \"C\" { fn f(); }", "needs a function"),
            ("mod m { fn f() {} }", "needs a function"),
            (
                "#[bloodlust_check::v2(schema = 2)] fn f() {}",
                "multiple contracts",
            ),
        ];

        for (item, expected) in cases {
            let expansion = expand("effects()", item, Markers::Omit);
            assert_eq!(expansion.matches("compile_error").count(), 1, "{expansion}");
            let expected: String = expected.split_whitespace().collect();
            assert!(expansion.contains(&expected), "`{item}` gave `{expansion}`");
        }

        for function in [
            "extern \"Rust\" fn f()",
            "fn f<'a: 'b, 'b>(x: &'a u8, y: &'b u8) where 'a: 'b",
        ] {
            assert_expansion(
                "effects()",
                &format!("{function} {{}}"),
                &format!("{function} {{ {NOTE} }}"),
            );
        }
    }
}
