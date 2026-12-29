//! The arguments of a contract, parsed once into a policy that cannot contradict itself

use std::collections::BTreeSet;

use crate::condition::Conditions;
use proc_macro2::{Span, TokenTree};
use quote::quote;
use syn::{
    Error, Ident, Lit, Result, Token,
    ext::IdentExt,
    parenthesized,
    parse::{Parse, ParseBuffer, ParseStream},
    token::Paren,
};

/// Host service that a function may use, ordered as the marker schema writes them
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Service {
    Fs,
    Net,
    Stdio,
    Clock,
    Env,
    Process,
}

impl Service {
    const ALL: [Self; 6] = [
        Self::Fs,
        Self::Net,
        Self::Stdio,
        Self::Clock,
        Self::Env,
        Self::Process,
    ];

    /// Name shared by the contract syntax and the marker schema
    pub const fn name(self) -> &'static str {
        match self {
            Self::Fs => "fs",
            Self::Net => "net",
            Self::Stdio => "stdio",
            Self::Clock => "clock",
            Self::Env => "env",
            Self::Process => "process",
        }
    }
}

impl TryFrom<&Ident> for Service {
    type Error = Error;

    fn try_from(ident: &Ident) -> Result<Self> {
        let name = ident.to_string();
        if let Some(service) = Self::ALL.into_iter().find(|service| service.name() == name) {
            return Ok(service);
        }

        let suggestion = Self::ALL
            .into_iter()
            .map(|service| (edit_distance(&name, service.name()), service.name()))
            .filter(|(distance, candidate)| *distance <= candidate.len() / 2)
            .min()
            .map(|(_, candidate)| format!("did you mean `{candidate}`? "))
            .unwrap_or_default();
        let supported = Self::ALL.map(|service| format!("`{}`", service.name()));

        Err(Error::new(
            ident.span(),
            format!(
                "unknown service `{name}`, {suggestion}supported services are {}",
                supported.join(", ")
            ),
        ))
    }
}

/// Limits of `budget(...)`, which always has at least one
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Budget {
    Allocations(u64),
    Bytes(u64),
    Both { allocations: u64, bytes: u64 },
}

impl Budget {
    /// Returns the request limit, or `None` when requests are unlimited
    pub const fn allocations(self) -> Option<u64> {
        match self {
            Self::Allocations(allocations) | Self::Both { allocations, .. } => Some(allocations),
            Self::Bytes(_) => None,
        }
    }

    /// Returns the byte limit, or `None` when bytes are unlimited
    pub const fn bytes(self) -> Option<u64> {
        match self {
            Self::Bytes(bytes) | Self::Both { bytes, .. } => Some(bytes),
            Self::Allocations(_) => None,
        }
    }
}

/// Limit that a contract sets for allocation
///
/// A budget stays distinct from `no_alloc` even when every limit is zero
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Allocation {
    /// `no_alloc`, which only the checker enforces
    None,
    /// `budget(allocations = ...)`, which only the checker enforces
    Requests(u64),
    /// `no_alloc(runtime)`, which also has a guard in the program
    GuardedNone,
    /// `budget(..., runtime)`, which has a guard in the program
    Guarded(Budget),
}

/// Allocation clause and the location of its declaration
#[derive(Debug, Clone, Copy)]
pub struct AllocationClause {
    /// Declared limit
    pub allocation: Allocation,
    /// Name of the clause in the source, where a missing guard is reported
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanicMode {
    Always,
    IfValid,
}

/// A complete contract
#[derive(Debug)]
pub struct Policy {
    /// Upper bound on the services the function may use
    pub services: Option<BTreeSet<Service>>,
    pub conditions: Conditions,
    /// Allocation clause, or `None` to make no claim about allocation
    pub allocation: Option<AllocationClause>,
    /// Maximum logical copies, with zero for no_copy
    pub copies: Option<u64>,
    /// Require every cycle to spend caller steps
    pub steps: bool,
    /// Forbid every operation that can wait
    pub no_block: bool,
    /// Forbid every listed source of variation
    pub deterministic: bool,
    /// Maximum bytes of stack, which only the checker reads
    pub stack: Option<u64>,
    /// Forbid every path to the start of a panic
    pub no_panic: Option<PanicMode>,
}

/// Limits inside of one `budget(...)`, at least one of them present
struct Limits {
    heap: Option<Allocation>,
    copies: Option<u64>,
    stack: Option<u64>,
}

impl Parse for Policy {
    fn parse(input: ParseStream<'_>) -> Result<Self> {
        let mut services = None;
        let mut conditions = Conditions::default();
        let mut allocation = None;
        let mut steps = false;
        let mut no_block = false;
        let mut deterministic = false;
        let mut no_panic = None;
        let mut conditional = None;
        let mut budget_seen = false;
        let mut copies = None;
        let mut stack = None;

        comma_separated(input, |input| {
            let clause = Ident::parse_any(input)?;

            match clause.to_string().as_str() {
                "requires" | "ensures" => {
                    let args =
                        arguments(input, &clause, "`requires(n > 0)` or `ensures(|r| r > 0)`")?;
                    let field = if clause == "requires" {
                        &mut conditions.requires
                    } else {
                        &mut conditions.ensures
                    };
                    if field.replace(args.parse()?).is_some() {
                        return Err(Error::new_spanned(
                            &clause,
                            format!("duplicate `{clause}`, combine conditions with `&&`"),
                        ));
                    }
                }
                "effects" => {
                    let arguments = arguments(input, &clause, "`effects()` or `effects(clock)`")?;
                    if services.is_some() {
                        return Err(Error::new(
                            clause.span(),
                            "duplicate `effects(...)`, list every service in one clause",
                        ));
                    }
                    services = Some(parse_services(&arguments)?);
                }
                "no_alloc" => {
                    let limit = parse_no_alloc(input, &clause)?;
                    set_allocation(&mut allocation, &clause, limit)?;
                }
                "steps" if steps => {
                    return Err(Error::new(
                        clause.span(),
                        "duplicate `steps`, keep one clause",
                    ));
                }
                "steps" => steps = true,
                "no_block" if no_block => {
                    return Err(Error::new(
                        clause.span(),
                        "duplicate `no_block`, keep one clause",
                    ));
                }
                "no_block" => no_block = true,
                "no_panic" if no_panic.is_some() => {
                    return Err(Error::new(
                        clause.span(),
                        "duplicate `no_panic`, keep one clause",
                    ));
                }
                "no_panic" if input.peek(Paren) => {
                    let args = arguments(input, &clause, "`no_panic(if_valid)`")?;
                    let mode = Ident::parse_any(&args)?;
                    if mode != "if_valid" || !args.is_empty() {
                        return Err(Error::new(
                            mode.span(),
                            "write `no_panic` or `no_panic(if_valid)`",
                        ));
                    }
                    conditional = Some(mode.span());
                    no_panic = Some(PanicMode::IfValid);
                }
                "no_panic" => no_panic = Some(PanicMode::Always),
                "deterministic" if deterministic => {
                    return Err(Error::new(
                        clause.span(),
                        "duplicate `deterministic`, keep one clause",
                    ));
                }
                "deterministic" => deterministic = true,
                "no_copy" => set_copies(&mut copies, &clause, 0)?,
                "budget" => {
                    if budget_seen {
                        return Err(Error::new(
                            clause.span(),
                            "duplicate `budget(...)`, put all limits in one clause",
                        ));
                    }
                    budget_seen = true;
                    let arguments = arguments(input, &clause, "`budget(allocations = 4)`")?;
                    let limits = parse_budget(&arguments, clause.span())?;
                    if let Some(limit) = limits.heap {
                        set_allocation(&mut allocation, &clause, limit)?;
                    }
                    if let Some(limit) = limits.copies {
                        set_copies(&mut copies, &clause, limit)?;
                    }
                    stack = limits.stack;
                }
                name => {
                    return Err(Error::new(
                        clause.span(),
                        format!(
                            "unknown contract option `{name}`, supported options are \
                             `effects(...)`, `no_alloc`, `no_alloc(runtime)`, `no_copy`, `no_block`, `deterministic`, `no_panic`, `requires(...)`, `ensures(...)`, `steps` and `budget(...)`"
                        ),
                    ));
                }
            }

            Ok(())
        })?;

        if let Some(span) = conditional
            && conditions.requires.is_none()
        {
            return Err(Error::new(
                span,
                "`no_panic(if_valid)` needs `requires(...)` in this contract",
            ));
        }
        if services.is_none()
            && (conditions.is_empty()
                || allocation.is_some()
                || copies.is_some()
                || steps
                || no_block
                || deterministic
                || no_panic.is_some()
                || stack.is_some())
        {
            return Err(Error::new(
                Span::call_site(),
                "missing `effects(...)`, write `effects()` when the function uses no service",
            ));
        }

        Ok(Self {
            services,
            conditions,
            allocation,
            copies,
            steps,
            no_block,
            deterministic,
            stack,
            no_panic,
        })
    }
}

fn set_copies(current: &mut Option<u64>, clause: &Ident, limit: u64) -> Result<()> {
    if current.replace(limit).is_some() {
        return Err(Error::new(
            clause.span(),
            "duplicate copy limit, use `no_copy` or `budget(copies = ...)` once",
        ));
    }
    Ok(())
}

fn parse_no_alloc(input: ParseStream<'_>, clause: &Ident) -> Result<Allocation> {
    if !input.peek(Paren) {
        return Ok(Allocation::None);
    }

    let mode;
    parenthesized!(mode in input);
    if mode.is_empty() {
        return Err(Error::new(
            clause.span(),
            "empty `no_alloc()`, use `no_alloc` for the checker alone or `no_alloc(runtime)` to add a run-time guard",
        ));
    }
    let name = Ident::parse_any(&mode)?;
    let allocation = match name.to_string().as_str() {
        "runtime" => Allocation::GuardedNone,
        // the spelling of 0.5, when plain `no_alloc` had a guard
        "static" => Allocation::None,
        _ => {
            return Err(Error::new(
                name.span(),
                "unknown allocation mode, use `no_alloc` for the checker alone or `no_alloc(runtime)` to add a run-time guard",
            ));
        }
    };
    if !mode.is_empty() {
        return Err(mode.error(format!("expected only `{name}`, write `no_alloc({name})`")));
    }
    Ok(allocation)
}

fn set_allocation(
    current: &mut Option<AllocationClause>,
    clause: &Ident,
    allocation: Allocation,
) -> Result<()> {
    let new = AllocationClause {
        allocation,
        span: clause.span(),
    };
    let previous = current.replace(new).map(|clause| clause.allocation);
    let message = match (previous, allocation) {
        (None, _) => return Ok(()),
        (Some(Allocation::None), Allocation::None)
        | (Some(Allocation::GuardedNone), Allocation::GuardedNone) => {
            "duplicate `no_alloc`, remove the repetition"
        }
        (Some(Allocation::None), Allocation::GuardedNone)
        | (Some(Allocation::GuardedNone), Allocation::None) => {
            "conflicting allocation clauses, keep `no_alloc` for the checker alone or `no_alloc(runtime)` to add a run-time guard"
        }
        (Some(_), _) => "conflicting allocation clauses, keep either `no_alloc` or `budget(...)`",
    };

    Err(Error::new(clause.span(), message))
}

fn parse_services(input: ParseStream<'_>) -> Result<BTreeSet<Service>> {
    let mut services = BTreeSet::new();

    comma_separated(input, |input| {
        let ident = Ident::parse_any(input)?;
        let service = Service::try_from(&ident)?;
        if !services.insert(service) {
            return Err(Error::new(
                ident.span(),
                format!("duplicate service `{ident}`, remove the repetition"),
            ));
        }

        Ok(())
    })?;

    Ok(services)
}

fn parse_budget(input: ParseStream<'_>, clause: Span) -> Result<Limits> {
    let mut copies = None;
    let mut stack = None;
    let mut allocations = None;
    let mut bytes = None;
    let mut bytes_span = None;
    let mut runtime = None;

    comma_separated(input, |input| {
        let field = Ident::parse_any(input)?;
        if field == "runtime" {
            return match runtime.replace(field.span()) {
                None => Ok(()),
                Some(_) => Err(Error::new(
                    field.span(),
                    "duplicate `runtime`, remove the repetition",
                )),
            };
        }
        let limit = match field.to_string().as_str() {
            "allocations" => &mut allocations,
            "bytes" => {
                bytes_span.get_or_insert(field.span());
                &mut bytes
            }
            "copies" => &mut copies,
            "stack" => &mut stack,
            name => {
                return Err(Error::new(
                    field.span(),
                    format!(
                        "unknown budget field `{name}`, supported fields are `allocations`, `bytes`, `copies`, `stack` and `runtime`"
                    ),
                ));
            }
        };
        input.parse::<Token![=]>()?;
        if limit.replace(parse_limit(input)?).is_some() {
            return Err(Error::new(
                field.span(),
                format!("duplicate budget field `{field}`, keep one limit"),
            ));
        }

        Ok(())
    })?;

    let heap = match (allocations, bytes.zip(bytes_span), runtime) {
        (Some(allocations), Some((bytes, _)), Some(_)) => {
            Some(Allocation::Guarded(Budget::Both { allocations, bytes }))
        }
        (Some(allocations), None, Some(_)) => {
            Some(Allocation::Guarded(Budget::Allocations(allocations)))
        }
        (None, Some((bytes, _)), Some(_)) => Some(Allocation::Guarded(Budget::Bytes(bytes))),
        (Some(allocations), None, None) => Some(Allocation::Requests(allocations)),
        (_, Some((_, span)), None) => {
            return Err(Error::new(
                span,
                "a byte limit needs a run-time guard, because the checker counts requests and not bytes. Add `runtime`, for example `budget(bytes = 4096, runtime)`",
            ));
        }
        (None, None, Some(span)) => {
            return Err(Error::new(
                span,
                "`runtime` needs a limit on `allocations` or `bytes`",
            ));
        }
        (None, None, None) if copies.is_some() || stack.is_some() => None,
        (None, None, None) => {
            return Err(Error::new(
                clause,
                "empty `budget()`, set `allocations`, `bytes`, `copies` or `stack`",
            ));
        }
    };

    Ok(Limits {
        heap,
        copies,
        stack,
    })
}

fn parse_limit(input: ParseStream<'_>) -> Result<u64> {
    // syn would fold the sign into the literal and report it as an overflow
    if input.peek(Token![-]) {
        let sign: Token![-] = input.parse()?;
        let value: Option<TokenTree> = input.parse()?;

        return Err(Error::new_spanned(
            quote!(#sign #value),
            format!(
                "negative budget limit, write a decimal integer from 0 to {}",
                u64::MAX
            ),
        ));
    }

    let expected = "expected a decimal integer literal such as `4096`";
    let literal: Lit = input
        .parse()
        .map_err(|error| Error::new(error.span(), expected))?;
    let Lit::Int(literal) = literal else {
        return Err(Error::new(literal.span(), expected));
    };

    let digits = literal.base10_digits();
    let source = literal.to_string();
    if !literal.suffix().is_empty() {
        return Err(Error::new(
            literal.span(),
            format!("suffixed budget limit `{source}`, write `{digits}`"),
        ));
    }
    if ["0x", "0o", "0b"]
        .iter()
        .any(|prefix| source.starts_with(prefix))
    {
        return Err(Error::new(
            literal.span(),
            format!("budget limit `{source}` is not decimal, write `{digits}`"),
        ));
    }

    // only the range can still be wrong
    digits.parse().map_err(|_| {
        Error::new(
            literal.span(),
            format!(
                "budget limit `{source}` is too large, the maximum is {}",
                u64::MAX
            ),
        )
    })
}

fn arguments<'a>(input: ParseStream<'a>, clause: &Ident, example: &str) -> Result<ParseBuffer<'a>> {
    if !input.peek(Paren) {
        return Err(Error::new(
            clause.span(),
            format!("`{clause}` needs parentheses, for example {example}"),
        ));
    }

    let arguments;
    parenthesized!(arguments in input);

    Ok(arguments)
}

fn comma_separated(
    input: ParseStream<'_>,
    mut element: impl FnMut(ParseStream<'_>) -> Result<()>,
) -> Result<()> {
    while !input.is_empty() {
        element(input)?;
        if !input.is_empty() {
            input.parse::<Token![,]>()?;
        }
    }

    Ok(())
}

/// Counts the single character edits between two names
fn edit_distance(left: &str, right: &str) -> usize {
    let mut row: Vec<usize> = (0..=right.chars().count()).collect();

    for (i, a) in left.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, b) in right.chars().enumerate() {
            let substitution = diagonal + usize::from(a != b);
            diagonal = row[j + 1];
            row[j + 1] = substitution.min(diagonal + 1).min(row[j] + 1);
        }
    }

    row[right.chars().count()]
}

#[cfg(test)]
mod tests {
    use super::{Allocation, Budget, Policy, Service};

    fn parse(source: &str) -> Result<Policy, String> {
        syn::parse_str(source).map_err(|error| error.to_string())
    }

    #[test]
    fn accepts_every_clause_in_any_order() {
        let limit = |policy: &Policy| policy.allocation.map(|clause| clause.allocation);

        let policy =
            parse("budget(runtime, bytes = 4_096, allocations = 4,), effects(process, fs, clock),")
                .unwrap();
        let services = [Service::Fs, Service::Clock, Service::Process];
        assert_eq!(policy.services, Some(services.into()));
        assert_eq!(
            limit(&policy),
            Some(Allocation::Guarded(Budget::Both {
                allocations: 4,
                bytes: 4096,
            }))
        );

        let maximum = parse("effects(), budget(bytes = 18446744073709551615, runtime)").unwrap();
        assert_eq!(
            limit(&maximum),
            Some(Allocation::Guarded(Budget::Bytes(u64::MAX)))
        );
        for (clause, expected) in [
            ("no_alloc", Allocation::None),
            ("no_alloc(static)", Allocation::None),
            ("no_alloc(runtime)", Allocation::GuardedNone),
            ("budget(allocations = 3)", Allocation::Requests(3)),
            (
                "budget(copies = 1, allocations = 0)",
                Allocation::Requests(0),
            ),
            (
                "budget(allocations = 3, runtime)",
                Allocation::Guarded(Budget::Allocations(3)),
            ),
        ] {
            let policy = parse(&format!("effects(), {clause}")).unwrap();
            assert_eq!(limit(&policy), Some(expected), "{clause}");
        }
        assert_eq!(limit(&parse("effects()").unwrap()), None);
    }

    #[test]
    fn rejects_malformed_arguments() {
        let cases = [
            (
                "effects(), no_copy, budget(copies = 1)",
                "duplicate copy limit",
            ),
            (
                "effects(), budget(copies = 1), no_copy",
                "duplicate copy limit",
            ),
            (
                "effects(), budget(copies = 1, copies = 2)",
                "duplicate budget field",
            ),
            ("requires(n>0), requires(n<5)", "duplicate `requires`"),
            ("ensures(|_|true), ensures(|_|false)", "duplicate `ensures`"),
            ("requires(n>0), steps", "missing `effects(...)`"),
            ("requires(true), no_panic", "missing `effects(...)`"),
            (
                "effects(), budget(stack = 1, stack = 1)",
                "duplicate budget field `stack`",
            ),
            ("effects(), budget(stack = 1 << 9)", "expected `,`"),
            (
                "requires(true), budget(stack = 1)",
                "missing `effects(...)`",
            ),
            ("effects(), steps, steps", "duplicate `steps`"),
            ("effects(), no_block, no_block", "duplicate `no_block`"),
            ("effects(), no_block()", "expected `,`"),
            ("effects(), no_panic, no_panic", "duplicate `no_panic`"),
            ("effects(), no_panic(true)", "write `no_panic`"),
            (
                "effects(), no_panic, no_panic(if_valid)",
                "duplicate `no_panic`",
            ),
            (
                "effects(), no_panic(if_valid), ensures(|_| true)",
                "needs `requires(...)",
            ),
            (
                "effects(), deterministic, deterministic",
                "duplicate `deterministic`",
            ),
            ("effects(), deterministic()", "expected `,`"),
            ("", "missing `effects(...)`"),
            ("effects", "`effects` needs parentheses"),
            ("effects[]", "`effects` needs parentheses"),
            ("effects(\"fs\")", "expected ident"),
            ("effects(fs clock)", "expected `,`"),
            ("effects(static)", "unknown service `static`, supported"),
            (
                "effects(Clock)",
                "unknown service `Clock`, did you mean `clock`?",
            ),
            (
                "effects(clocks)",
                "unknown service `clocks`, did you mean `clock`?",
            ),
            ("effects() no_alloc", "expected `,`"),
            ("effects(), no_alloc, no_alloc", "duplicate `no_alloc`"),
            ("effects(), no_alloc()", "empty `no_alloc()`"),
            (
                "effects(), no_alloc(runtime), no_alloc(runtime)",
                "duplicate `no_alloc`",
            ),
            (
                "effects(), no_alloc(runtime), no_alloc",
                "keep `no_alloc` for the checker alone or `no_alloc(runtime)`",
            ),
            (
                "effects(), no_alloc(runtime, runtime)",
                "expected only `runtime`",
            ),
            (
                "effects(), budget(allocations = 1), no_alloc",
                "keep either `no_alloc` or `budget(...)`",
            ),
            (
                "effects(), budget(bytes = 1)",
                "a byte limit needs a run-time guard",
            ),
            (
                "effects(), budget(allocations = 1, bytes = 1)",
                "a byte limit needs a run-time guard",
            ),
            (
                "effects(), budget(copies = 1, runtime)",
                "`runtime` needs a limit on `allocations` or `bytes`",
            ),
            (
                "effects(), budget(runtime)",
                "`runtime` needs a limit on `allocations` or `bytes`",
            ),
            (
                "effects(), budget(runtime, allocations = 1, runtime)",
                "duplicate `runtime`",
            ),
            ("effects(), budget", "`budget` needs parentheses"),
            ("effects(), budget(bytes)", "expected `=`"),
            (
                "effects(), budget(bytes = )",
                "expected a decimal integer literal",
            ),
            (
                "effects(), budget(bytes = MAX)",
                "expected a decimal integer literal",
            ),
            (
                "effects(), budget(bytes = 1.0)",
                "expected a decimal integer literal",
            ),
            (
                "effects(), budget(bytes = \"1\")",
                "expected a decimal integer literal",
            ),
            (
                "effects(), budget(bytes = 0x10)",
                "`0x10` is not decimal, write `16`",
            ),
            (
                "effects(), budget(bytes = 0b11)",
                "`0b11` is not decimal, write `3`",
            ),
            ("effects(), budget(bytes = 4 * 2)", "expected `,`"),
            (
                "effects(), budget(copies = 1), budget(allocations = 1)",
                "duplicate `budget(...)`",
            ),
            (
                "effects(), budget(bytes = 1, runtime), no_alloc",
                "conflicting allocation clauses",
            ),
        ];

        for (source, expected) in cases {
            let error = parse(source).expect_err(source);
            assert!(error.contains(expected), "`{source}` reported `{error}`");
        }
    }
}
