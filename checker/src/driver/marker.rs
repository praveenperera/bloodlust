//! Contract markers, from attribute tokens to validated roots

use std::{env, sync::OnceLock};

use bloodlust_checker::{
    command::unit::MARKER_TOOL,
    policy::{
        AllocationPolicy, Contract, InvalidValue, MarkerError, MarkerRecord, PanicMode, RootPath,
    },
    report::EMIT_MARKERS_ENV,
};
use rustc_abi::ExternAbi;
use rustc_ast::{
    ast::LitKind,
    token::{Delimiter, Lit, LitKind as TokenLitKind, TokenKind},
    tokenstream::{TokenStream, TokenStreamIter, TokenTree},
};
use rustc_attr_ir::{AttrArgs, AttrItem, Attribute};
use rustc_hir::{Constness, HirId, Node, def::DefKind, def_id::LocalDefId};
use rustc_hir_id::definitions::{DefPathData, DefPathDataName};
use rustc_interface::{DEFAULT_QUERY_PROVIDERS, interface::Config};
use rustc_middle::ty::{
    GenericParamDefKind, TyCtxt,
    print::{with_no_trimmed_paths, with_no_visible_paths},
};
use rustc_middle::util::Providers;
use rustc_span::{Ident, Symbol, SyntaxContext};
use thiserror::Error;

// rustc's query provider is a function pointer, and each driver process checks one crate
static TOOL: OnceLock<String> = OnceLock::new();

/// Chooses a private attribute namespace so user macros keep their original resolution
pub fn namespace(name: &str) -> &'static str {
    TOOL.get_or_init(|| format!("bloodlust_check_{}", name.replace('-', "_")))
}

/// Asks `#[contract]` for markers in the crate that this process compiles
///
/// # Safety
///
/// No other thread may read or write the environment at the same time
pub unsafe fn request(name: &str) {
    // SAFETY: the caller guarantees that no other thread uses the environment
    unsafe {
        env::set_var(EMIT_MARKERS_ENV, "1");
        env::set_var(MARKER_TOOL, namespace(name));
    }
}

fn tool() -> &'static str {
    TOOL.get().expect("marker namespace set before compilation")
}

/// Adds the marker namespace to rustc's attribute tools only for the selected crate
pub fn register(config: &mut Config) {
    config.override_queries = Some(|_, providers| provide(providers));
}

/// Does the same as [`register`] for a caller that overrides other queries as well
pub fn provide(providers: &mut Providers) {
    // preserve the crate's own registrations without enabling features or changing its AST
    providers.queries.registered_attr_tools = |tcx, ()| {
        let mut tools = (DEFAULT_QUERY_PROVIDERS.queries.registered_attr_tools)(tcx, ());
        if !tools.iter().any(|ident| ident.name.as_str() == tool()) {
            tools.insert(Ident::with_dummy_span(Symbol::intern(tool())));
        }
        tools
    };
}

/// Marker that cannot be read as exactly one contract
#[derive(Debug, Error)]
#[error("invalid contract marker at {site}: {problem}")]
pub struct MarkerFailure {
    site: String,
    problem: MarkerProblem,
}

#[derive(Debug, Error)]
enum MarkerProblem {
    #[error("unknown attribute `{0}`")]
    UnknownAttribute(String),
    #[error("the item has more than one marker")]
    Repeated,
    #[error("only an item can carry a marker")]
    NotAnItem,
    #[error("expected {0}")]
    Expected(&'static str),
    #[error("unknown field `{0}`")]
    UnknownField(String),
    #[error("unknown clause `{0}`")]
    UnknownClause(String),
    #[error("field `{0}` is repeated")]
    RepeatedField(String),
    #[error("field `{0}` is missing")]
    MissingField(&'static str),
    #[error(
        "`{0}` needs a function with one body, not a generic function. Move it to a function that calls this one with concrete types"
    )]
    Generic(&'static str),
    #[error("`{clause}` needs a function with one body, not {what}")]
    WithoutBody {
        clause: &'static str,
        what: &'static str,
    },
    #[error(transparent)]
    Contract(#[from] MarkerError),
    #[error(transparent)]
    Path(#[from] InvalidValue),
}

/// Item that carries a valid contract
pub struct MarkedItem {
    /// Links the input witness only to the contract expansion that made it
    pub expansion: SyntaxContext,
    /// The annotated item
    pub def_id: LocalDefId,
    /// Path from the crate root, independent of any alias of the crate
    pub path: RootPath,
    /// Declared policy
    pub contract: Contract,
    /// Whether the item can be the start of a check
    pub form: RootForm,
}

/// Whether an annotated item can be analyzed as a root
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootForm {
    /// Function whose implementations are all known at the root
    Concrete,
    /// Function with its own or inherited type or const parameters
    Generic,
    /// Anything else, with the first reason found
    Unsupported(&'static str),
}

/// Finds every marker in the local crate, whether or not its item is used
pub fn discover(tcx: TyCtxt<'_>) -> Result<Vec<MarkedItem>, MarkerFailure> {
    let mut items = Vec::new();
    for owner in tcx.hir_crate_items(()).owners() {
        // the map also holds statements, expressions, fields and parameters of the owner
        for (local_id, attributes) in tcx.hir_attr_map(owner).map.iter() {
            let hir_id = HirId {
                owner,
                local_id: *local_id,
            };
            // the constructor of a unit or tuple struct repeats the attributes of the struct
            if matches!(tcx.hir_node(hir_id), Node::Ctor(_)) {
                continue;
            }
            if let Some(item) = read_attributes(tcx, hir_id, attributes)? {
                items.push(item);
            }
        }
    }

    Ok(items)
}

fn read_attributes(
    tcx: TyCtxt<'_>,
    hir_id: HirId,
    attributes: &[Attribute],
) -> Result<Option<MarkedItem>, MarkerFailure> {
    let is_crate = hir_id == rustc_hir::CRATE_HIR_ID;
    let mut found = None;
    for item in attributes.iter().filter_map(tool_attribute) {
        let fail = |problem| MarkerFailure {
            site: tcx.sess.source_map().span_to_diagnostic_string(item.span),
            problem,
        };
        let name = item.path.segments[1..]
            .iter()
            .map(|segment| segment.as_str())
            .collect::<Vec<_>>()
            .join("::");
        match name.as_str() {
            "v2" => {}
            "witness" if matches!(tcx.hir_node(hir_id), Node::Item(item) if matches!(tcx.def_kind(item.owner_id.def_id), DefKind::Const)) =>
            {
                continue;
            }
            _ => return Err(fail(MarkerProblem::UnknownAttribute(name))),
        }
        if found.is_some() {
            return Err(fail(MarkerProblem::Repeated));
        }

        let contract = parse_contract(item).map_err(fail)?;
        let def_id = hir_id
            .as_owner()
            .filter(|_| !is_crate)
            .ok_or_else(|| fail(MarkerProblem::NotAnItem))?
            .def_id;
        let path = root_path(tcx, def_id).map_err(|error| fail(error.into()))?;
        let form = root_form(tcx, def_id, contract.allocation);
        // an executable has one body to measure or many, so the source check already refuses these
        if let Some(clause) = contract.executable_clause() {
            match form {
                RootForm::Concrete => {}
                RootForm::Generic => return Err(fail(MarkerProblem::Generic(clause))),
                RootForm::Unsupported(what) => {
                    return Err(fail(MarkerProblem::WithoutBody { clause, what }));
                }
            }
        }
        found = Some(MarkedItem {
            expansion: item.span.ctxt(),
            def_id,
            path,
            contract,
            form,
        });
    }

    Ok(found)
}

/// Returns the item of an attribute in the tool namespace
pub(super) fn tool_attribute(attribute: &Attribute) -> Option<&AttrItem> {
    let Attribute::Tool(item) = attribute else {
        return None;
    };
    let namespace = item.path.segments.first()?;
    (namespace.as_str() == tool()).then_some(&**item)
}

fn parse_contract(item: &AttrItem) -> Result<Contract, MarkerProblem> {
    let mut tokens = Tokens::of(item)?;
    let mut schema = None;
    let mut effects = None;
    let mut alloc = None;
    let mut allocations = None;
    let mut bytes = None;
    let mut clauses = None;
    while let Some(field) = tokens.next_field()? {
        let is_new = match field.as_str() {
            "schema" => set(&mut schema, tokens.assigned(Tokens::integer)?),
            "effects" => set(&mut effects, Some(tokens.services()?)),
            "run_time_only" => set(&mut effects, None),
            "alloc" => set(&mut alloc, tokens.assigned(Tokens::string)?),
            "allocations" => set(&mut allocations, tokens.assigned(Tokens::integer)?),
            "bytes" => set(&mut bytes, tokens.assigned(Tokens::integer)?),
            "clauses" => set(&mut clauses, tokens.clauses()?),
            _ => return Err(MarkerProblem::UnknownField(field)),
        };
        if !is_new {
            return Err(MarkerProblem::RepeatedField(field));
        }
        tokens.separator()?;
    }

    let clauses = clauses.ok_or(MarkerProblem::MissingField("clauses"))?;
    let effects = effects.ok_or(MarkerProblem::MissingField("effects"))?;
    let record = MarkerRecord {
        schema: schema.ok_or(MarkerProblem::MissingField("schema"))?,
        run_time_only: effects.is_none(),
        effects: effects.unwrap_or_default(),
        requires: clauses.requires,
        ensures: clauses.ensures,
        alloc: alloc.ok_or(MarkerProblem::MissingField("alloc"))?,
        allocations,
        bytes,
        copies: clauses.copies,
        steps: clauses.steps.is_some(),
        no_block: clauses.no_block.is_some(),
        deterministic: clauses.deterministic.is_some(),
        stack: clauses.stack,
        no_panic: clauses.no_panic,
    };

    Ok(Contract::try_from(record)?)
}

/// Claims beyond services and allocation, each absent unless the contract asks for it
#[derive(Default)]
struct Clauses {
    requires: Option<String>,
    ensures: Option<String>,
    copies: Option<u64>,
    steps: Option<()>,
    no_block: Option<()>,
    deterministic: Option<()>,
    stack: Option<u64>,
    no_panic: Option<PanicMode>,
}

fn set<T>(slot: &mut Option<T>, value: T) -> bool {
    slot.replace(value).is_none()
}

/// Cursor over the tokens inside one pair of parentheses
struct Tokens<'a> {
    trees: std::iter::Peekable<TokenStreamIter<'a>>,
}

impl<'a> Tokens<'a> {
    fn of(item: &'a AttrItem) -> Result<Self, MarkerProblem> {
        match &item.args {
            AttrArgs::Delimited(args) if args.delim == Delimiter::Parenthesis => {
                Ok(Self::new(&args.tokens))
            }
            _ => Err(MarkerProblem::Expected("arguments in parentheses")),
        }
    }

    fn new(stream: &'a TokenStream) -> Self {
        Self {
            trees: stream.iter().peekable(),
        }
    }

    fn next_field(&mut self) -> Result<Option<String>, MarkerProblem> {
        match self.trees.next() {
            None => Ok(None),
            Some(TokenTree::Token(token, _)) => match token.ident() {
                Some((ident, _)) => Ok(Some(ident.name.to_string())),
                None => Err(MarkerProblem::Expected("a name")),
            },
            Some(TokenTree::Delimited(..)) => Err(MarkerProblem::Expected("a name")),
        }
    }

    fn assigned<T>(
        &mut self,
        value: impl FnOnce(&mut Self) -> Result<T, MarkerProblem>,
    ) -> Result<T, MarkerProblem> {
        match self.trees.next() {
            Some(TokenTree::Token(token, _)) if token.kind == TokenKind::Eq => value(self),
            _ => Err(MarkerProblem::Expected("`=`")),
        }
    }

    fn list(&mut self, expected: &'static str) -> Result<Self, MarkerProblem> {
        match self.trees.next() {
            Some(TokenTree::Delimited(_, _, Delimiter::Parenthesis, stream)) => {
                Ok(Self::new(stream))
            }
            _ => Err(MarkerProblem::Expected(expected)),
        }
    }

    fn clauses(&mut self) -> Result<Clauses, MarkerProblem> {
        let mut list = self.list("a list of clauses in parentheses")?;
        let mut clauses = Clauses::default();
        while let Some(clause) = list.next_field()? {
            let is_new = match clause.as_str() {
                "copies" => set(&mut clauses.copies, list.assigned(Tokens::integer)?),
                "steps" => set(&mut clauses.steps, ()),
                "no_block" => set(&mut clauses.no_block, ()),
                "deterministic" => set(&mut clauses.deterministic, ()),
                "stack" => set(&mut clauses.stack, list.assigned(Tokens::integer)?),
                "no_panic" => set(&mut clauses.no_panic, PanicMode::Always),
                "no_panic_if_valid" => set(&mut clauses.no_panic, PanicMode::IfValid),
                "requires" => set(&mut clauses.requires, list.assigned(Tokens::string)?),
                "ensures" => set(&mut clauses.ensures, list.assigned(Tokens::string)?),
                _ => return Err(MarkerProblem::UnknownClause(clause)),
            };
            if !is_new {
                return Err(MarkerProblem::RepeatedField(clause));
            }
            list.separator()?;
        }

        Ok(clauses)
    }

    fn services(&mut self) -> Result<Vec<String>, MarkerProblem> {
        let mut list = self.list("a list of services in parentheses")?;
        let mut services = Vec::new();
        while let Some(service) = list.next_field()? {
            services.push(service);
            list.separator()?;
        }

        Ok(services)
    }

    fn separator(&mut self) -> Result<(), MarkerProblem> {
        match self.trees.next() {
            None => Ok(()),
            Some(TokenTree::Token(token, _)) if token.kind == TokenKind::Comma => Ok(()),
            Some(_) => Err(MarkerProblem::Expected("`,`")),
        }
    }

    fn literal(&mut self) -> Option<Lit> {
        match self.trees.next()? {
            TokenTree::Token(token, _) => match token.kind {
                TokenKind::Literal(literal) => Some(literal),
                _ => None,
            },
            // a literal that went through a macro can sit in an invisible group
            TokenTree::Delimited(_, _, Delimiter::Invisible(_), stream) => {
                let mut group = Tokens::new(stream);
                let literal = group.literal()?;
                group.end().is_ok().then_some(literal)
            }
            TokenTree::Delimited(..) => None,
        }
    }

    fn integer(&mut self) -> Result<u64, MarkerProblem> {
        const EXPECTED: MarkerProblem =
            MarkerProblem::Expected("an unsuffixed decimal integer that fits in 64 bits");
        let literal = self
            .literal()
            .filter(|literal| literal.kind == TokenLitKind::Integer && literal.suffix.is_none())
            .ok_or(EXPECTED)?;
        let digits = literal.symbol.as_str();
        // `u64::from_str` accepts a sign, and other bases only fail there by accident
        if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(EXPECTED);
        }

        digits.parse().map_err(|_| EXPECTED)
    }

    fn string(&mut self) -> Result<String, MarkerProblem> {
        const EXPECTED: MarkerProblem = MarkerProblem::Expected("a string");
        let literal = self.literal().ok_or(EXPECTED)?;
        match LitKind::from_token_lit(literal) {
            Ok(LitKind::Str(value, _)) => Ok(value.to_string()),
            _ => Err(EXPECTED),
        }
    }

    fn end(&mut self) -> Result<(), MarkerProblem> {
        match self.trees.next() {
            None => Ok(()),
            Some(_) => Err(MarkerProblem::Expected("the end of the arguments")),
        }
    }
}

/// Builds the path of an item from its definition, so re-exports and aliases have no influence
pub(super) fn root_path(tcx: TyCtxt<'_>, def_id: LocalDefId) -> Result<RootPath, InvalidValue> {
    let mut path = definition_path(tcx, def_id);
    if matches!(tcx.def_kind(def_id), DefKind::Fn | DefKind::AssocFn) {
        let parameters = tcx
            .generics_of(def_id)
            .own_params
            .iter()
            .filter_map(|param| match param.kind {
                GenericParamDefKind::Lifetime => None,
                GenericParamDefKind::Type {
                    synthetic: true, ..
                } => Some(format!("impl#{}", param.index)),
                GenericParamDefKind::Type { .. } => Some(param.name.to_string()),
                GenericParamDefKind::Const { .. } => Some(format!("const {}", param.name)),
            })
            .collect::<Vec<_>>();
        if !parameters.is_empty() {
            path.push_str(&format!("<{}>", parameters.join(", ")));
        }
    }

    RootPath::try_from(path)
}

/// Names a definition without its parameters, different for every definition of the crate
///
/// The compiler number distinguishes even impls whose printed types coincide
pub(super) fn definition_path(tcx: TyCtxt<'_>, def_id: LocalDefId) -> String {
    let mut segments = Vec::new();
    let mut current = def_id.to_def_id();
    while let Some(parent) = tcx.opt_parent(current) {
        let key = tcx.def_key(current).disambiguated_data;
        match key.data {
            DefPathData::Impl => {
                let target = with_no_trimmed_paths!(with_no_visible_paths!(match tcx
                    .impl_opt_trait_ref(current)
                {
                    Some(reference) => reference.skip_binder().to_string(),
                    None => tcx.type_of(current).skip_binder().to_string(),
                }));
                let target = target.replace('}', "%7D");
                segments.push(format!("{{impl#{} {target}}}", key.disambiguator));
            }
            DefPathData::ForeignMod => {}
            data => {
                let name = match data.name() {
                    DefPathDataName::Named(name) if key.disambiguator != 0 => {
                        format!("{name}#{}", key.disambiguator)
                    }
                    DefPathDataName::Named(name) => name.to_string(),
                    // closures and constants in one body are numbered separately
                    DefPathDataName::Anon { namespace } => {
                        format!("{{{namespace}#{}}}", key.disambiguator)
                    }
                };
                // modules and values can share a name, even when both contain functions
                let segment = if current == def_id.to_def_id()
                    || matches!(data.name(), DefPathDataName::Anon { .. })
                {
                    name
                } else {
                    match tcx.def_kind(current) {
                        DefKind::Fn | DefKind::AssocFn => format!("{{fn {name}}}"),
                        DefKind::Const | DefKind::AssocConst => format!("{{const {name}}}"),
                        DefKind::Static { .. } => format!("{{static {name}}}"),
                        _ => name,
                    }
                };
                segments.push(segment);
            }
        }
        current = parent;
    }
    segments.push("crate".to_owned());
    segments.reverse();
    segments.join("::")
}

/// Whether an item is defined in the body of a function, constant or static
pub(super) fn is_in_body(tcx: TyCtxt<'_>, def_id: LocalDefId) -> bool {
    let mut current = def_id.to_def_id();
    while let Some(parent) = tcx.opt_parent(current) {
        let anonymous = |id| matches!(tcx.def_kind(id), DefKind::Closure | DefKind::AnonConst);
        if !anonymous(current)
            && (anonymous(parent)
                || matches!(
                    tcx.def_kind(parent),
                    DefKind::Fn
                        | DefKind::AssocFn
                        | DefKind::Const
                        | DefKind::AssocConst
                        | DefKind::Static { .. }
                ))
        {
            return true;
        }
        current = parent;
    }
    false
}

pub(super) fn root_form(
    tcx: TyCtxt<'_>,
    def_id: LocalDefId,
    allocation: AllocationPolicy,
) -> RootForm {
    match unsupported_reason(tcx, def_id, allocation) {
        Some(reason) => RootForm::Unsupported(reason),
        None if tcx.generics_of(def_id).requires_monomorphization(tcx) => RootForm::Generic,
        None => RootForm::Concrete,
    }
}

fn unsupported_reason(
    tcx: TyCtxt<'_>,
    def_id: LocalDefId,
    allocation: AllocationPolicy,
) -> Option<&'static str> {
    match tcx.def_kind(def_id) {
        DefKind::AssocFn if tcx.trait_of_assoc(def_id.to_def_id()).is_some() => {
            return Some("trait declaration, put the contract on the implementation");
        }
        DefKind::Fn | DefKind::AssocFn => {}
        _ => return Some("item that is not a function"),
    }
    if tcx.is_foreign_item(def_id) || tcx.hir_maybe_body_owned_by(def_id).is_none() {
        return Some("function without a body");
    }
    if tcx.asyncness(def_id).is_async() || tcx.coroutine_kind(def_id).is_some() {
        return Some("async function");
    }
    if tcx.constness(def_id) != Constness::NotConst
        && matches!(
            allocation,
            AllocationPolicy::GuardedNone | AllocationPolicy::Guarded(_)
        )
    {
        return Some("const function with a run-time budget");
    }
    let signature = tcx.fn_sig(def_id).skip_binder().skip_binder();
    if !signature.safety().is_safe() {
        return Some("unsafe function");
    }
    if signature.abi() != ExternAbi::Rust {
        return Some("function with another ABI");
    }

    None
}
