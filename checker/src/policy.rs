//! Declared contracts, build identity and the reviewed expectation file

use std::{
    collections::BTreeSet,
    fmt::{self, Debug, Display, Formatter},
    str::FromStr,
};

use serde::{Deserialize, Deserializer, Serialize};
use thiserror::Error;
#[cfg(verus_only)]
use vstd::prelude::*;

#[cfg(verus_only)]
pub mod proof;
pub mod watch;

pub use watch::{Followed, MustFinish, Watch, parse_must_finish};

#[cfg(verus_only)]
verus! {
    broadcast use proof::lemma_empty;
}

/// Version of the marker attribute emitted by `#[contract]`
pub const MARKER_SCHEMA: u64 = 2;

/// Version of the expectation file
pub const EXPECTATION_SCHEMA: u32 = 2;

/// Text that is not a valid value of a named type
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("`{value}` is not a valid {expected}")]
pub struct InvalidValue {
    expected: &'static str,
    value: String,
}

impl InvalidValue {
    pub(crate) fn new(expected: &'static str, value: impl Into<String>) -> Self {
        Self {
            expected,
            value: value.into(),
        }
    }
}

/// Defines a string type that can only hold text accepted by its predicate
macro_rules! parsed_string {
    ($(#[$doc:meta])* $name:ident, $expected:literal, $is_valid:expr) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        #[cfg_attr(verus_only, verus_verify, verifier::external_derive(Serialize), verifier::external_derive(Deserialize))]
        pub struct $name(String);

        impl $name {
            /// Returns the validated text
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl Display for $name {
            fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl TryFrom<String> for $name {
            type Error = InvalidValue;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                let is_valid: fn(&str) -> bool = $is_valid;
                if is_valid(&value) {
                    Ok(Self(value))
                } else {
                    Err(InvalidValue::new($expected, value))
                }
            }
        }

        impl FromStr for $name {
            type Err = InvalidValue;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                Self::try_from(value.to_owned())
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }
    };
}

parsed_string!(
    /// Name of a Cargo package
    PackageName,
    "package name",
    is_cargo_name
);

parsed_string!(
    /// Name of a Cargo target, before Cargo replaces dashes in the crate name
    TargetName,
    "target name",
    is_cargo_name
);

parsed_string!(
    /// Name of a Cargo profile, which can be one of the project
    ProfileName,
    "profile name",
    is_cargo_name
);

impl From<Profile> for ProfileName {
    fn from(profile: Profile) -> Self {
        let name = match profile {
            Profile::Dev => "dev",
            Profile::Release => "release",
        };

        Self(name.to_owned())
    }
}

parsed_string!(
    /// Name of a Cargo feature
    FeatureName,
    "feature name",
    |value| !value.is_empty() && !value.contains(|c: char| c.is_whitespace() || c == ',')
);

parsed_string!(
    /// Path of a contract function from its crate root, such as `crate::scene::draw`
    RootPath,
    "root path starting with `crate::`",
    is_root_path
);

parsed_string!(
    /// Identity of one check, unique across runs
    RunId,
    "run ID of 1 to 64 lowercase letters, digits or dashes",
    |value| (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
);

parsed_string!(
    /// Full commit hash of a compiler
    CompilerCommit,
    "40-digit lowercase commit hash",
    |value| value.len() == 40
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
);

parsed_string!(
    /// Target triple of the analyzed build
    HostTriple,
    "host triple",
    |value| value.split('-').count() >= 3 && value.split('-').all(is_cargo_name)
);

parsed_string!(
    /// Stable name of a classification rule, such as `clock::instant-now`
    RuleId,
    "rule ID of lowercase words joined by `::`",
    |value| value.split("::").all(|word| {
        !word.is_empty()
            && word
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
);

fn is_cargo_name(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
}

fn is_root_path(value: &str) -> bool {
    let Some(mut path) = value.strip_prefix("crate::") else {
        return false;
    };
    loop {
        // an impl target can contain its own qualified names
        if let Some(header) = path.strip_prefix("{impl#") {
            let Some((header, rest)) = header.split_once("}::") else {
                return false;
            };
            let Some((number, target)) = header.split_once(' ') else {
                return false;
            };
            if number.parse::<u32>().is_err()
                || target.is_empty()
                || target.contains(char::is_control)
            {
                return false;
            }
            path = rest;
        } else if let Some((part, rest)) = path.split_once("::") {
            // a function can also sit in a closure or an unnamed constant
            let anonymous = ["{closure#", "{constant#"].into_iter().any(|prefix| {
                part.strip_prefix(prefix)
                    .and_then(|number| number.strip_suffix('}'))
                    .is_some_and(|number| number.parse::<u32>().is_ok())
            });
            if anonymous {
                path = rest;
                continue;
            }
            let name = ["{fn ", "{const ", "{static "]
                .into_iter()
                .find_map(|prefix| part.strip_prefix(prefix)?.strip_suffix('}'))
                .unwrap_or(part);
            // the length of an array in a tuple field can contain functions
            let field = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
            if !field && !is_path_segment(name) {
                return false;
            }
            path = rest;
        } else {
            break;
        }
    }
    if let Some((name, parameters)) = path.split_once('<') {
        let Some(parameters) = parameters.strip_suffix('>') else {
            return false;
        };
        return is_path_segment(name)
            && parameters.split(", ").all(|parameter| {
                is_path_segment(parameter.strip_prefix("const ").unwrap_or(parameter))
            });
    }
    is_path_segment(path)
}

fn is_path_segment(value: &str) -> bool {
    let name = value.strip_prefix("r#").unwrap_or(value);
    let name = match name.split_once('#') {
        Some((name, number)) if number.parse::<u32>().is_ok() => name,
        Some(_) => return false,
        None => name,
    };

    !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// Host service that a function can use
///
/// The declaration order is the canonical order of every list of services
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(verus_only, derive(StructuralEq))]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum Service {
    /// Files and directories
    Fs,
    /// Network connections and sockets
    Net,
    /// Standard input, output and error
    Stdio,
    /// Current time
    Clock,
    /// Environment variables, arguments and the current directory
    Env,
    /// Child processes
    Process,
}

#[cfg_attr(verus_only, verus_verify)]
impl Service {
    /// Every service in canonical order
    pub const ALL: [Self; 6] = [
        Self::Fs,
        Self::Net,
        Self::Stdio,
        Self::Clock,
        Self::Env,
        Self::Process,
    ];

    /// Returns the name used in contracts, expectation files and reports
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fs => "fs",
            Self::Net => "net",
            Self::Stdio => "stdio",
            Self::Clock => "clock",
            Self::Env => "env",
            Self::Process => "process",
        }
    }

    #[cfg_attr(verus_only, verus_spec(bit => ensures bit == proof::bit(self)))]
    const fn bit(self) -> u8 {
        #[cfg(verus_only)]
        proof! { proof::lemma_shifts(); }

        1 << self as u8
    }
}

impl Display for Service {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Service {
    type Err = InvalidValue;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|service| service.as_str() == value)
            .ok_or_else(|| InvalidValue::new("service", value))
    }
}

/// Set of services that always iterates in canonical order
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(try_from = "Vec<Service>", into = "Vec<Service>")]
#[cfg_attr(verus_only, derive(StructuralEq))]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct ServiceSet(u8);

#[cfg_attr(verus_only, verus_verify)]
impl ServiceSet {
    /// Set without any service
    #[cfg_attr(verus_only, verus_spec(ensures forall|s: Service| !proof::lists(Self::EMPTY, s)))]
    pub const EMPTY: Self = Self(0);

    /// Returns whether the set has no service
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns whether the set has `service`
    #[cfg_attr(verus_only, verus_spec(found => ensures found == proof::lists(self, service)))]
    pub const fn contains(self, service: Service) -> bool {
        self.0 & service.bit() != 0
    }

    /// Adds `service` and returns whether it was new
    #[cfg_attr(verus_only, verus_spec(is_new => ensures
        is_new == !proof::lists(*old(self), service),
        forall|s: Service| proof::lists(*final(self), s) <==> proof::lists(*old(self), s) || s == service))]
    pub const fn insert(&mut self, service: Service) -> bool {
        let is_new = !self.contains(service);
        self.0 |= service.bit();
        #[cfg(verus_only)]
        proof! {
            assert forall|s: Service| proof::lists(*self, s)
                <==> proof::lists(*old(self), s) || s == service by {
                proof::lemma_insert(old(self).0, service, s);
            }
        }

        is_new
    }

    /// Returns the services in either set
    #[must_use]
    #[cfg_attr(verus_only, verus_spec(both => ensures
        forall|s: Service| proof::lists(both, s) <==> proof::lists(self, s) || proof::lists(other, s),
        proof::rank(self) <= proof::rank(both) <= 255,
        proof::rank(self) == proof::rank(both) ==> both == self))]
    pub const fn union(self, other: Self) -> Self {
        #[cfg(verus_only)]
        proof! {
            assert forall|s: Service| #[trigger] proof::lists(Self(self.0 | other.0), s)
                <==> proof::lists(self, s) || proof::lists(other, s) by {
                proof::lemma_combine(self.0, other.0, s);
            }
            proof::lemma_rank(self.0, other.0);
        }

        Self(self.0 | other.0)
    }

    /// Returns the services in this set that are missing from `other`
    #[must_use]
    #[cfg_attr(verus_only, verus_spec(rest => ensures
        forall|s: Service| proof::lists(rest, s) <==> proof::lists(self, s) && !proof::lists(other, s)))]
    pub const fn difference(self, other: Self) -> Self {
        #[cfg(verus_only)]
        proof! {
            assert forall|s: Service| #[trigger] proof::lists(Self(self.0 & !other.0), s)
                <==> proof::lists(self, s) && !proof::lists(other, s) by {
                proof::lemma_combine(self.0, other.0, s);
            }
        }

        Self(self.0 & !other.0)
    }

    /// Iterates in canonical order
    #[cfg_attr(verus_only, verus_verify(external))]
    pub fn iter(self) -> impl Iterator<Item = Service> {
        Service::ALL
            .into_iter()
            .filter(move |service| self.contains(*service))
    }
}

impl Debug for ServiceSet {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}

impl FromIterator<Service> for ServiceSet {
    fn from_iter<I: IntoIterator<Item = Service>>(services: I) -> Self {
        let mut set = Self::EMPTY;
        for service in services {
            set.insert(service);
        }

        set
    }
}

impl From<ServiceSet> for Vec<Service> {
    fn from(set: ServiceSet) -> Self {
        set.iter().collect()
    }
}

/// Service that a declaration names more than once
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("service `{0}` is listed more than once")]
pub struct DuplicateService(pub Service);

impl TryFrom<Vec<Service>> for ServiceSet {
    type Error = DuplicateService;

    fn try_from(services: Vec<Service>) -> Result<Self, Self::Error> {
        let mut set = Self::EMPTY;
        for service in services {
            if !set.insert(service) {
                return Err(DuplicateService(service));
            }
        }

        Ok(set)
    }
}

/// Numeric limits of a `budget(...)` clause, with at least one of them present
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct AllocationLimits(Bound);

/// Keeps a budget with no limit unrepresentable
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
enum Bound {
    Allocations(u64),
    Bytes(u64),
    Both { allocations: u64, bytes: u64 },
}

/// Budget that limits neither dimension
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("a limited allocation policy needs `allocations`, `bytes` or both")]
#[cfg_attr(verus_only, verus_verify)]
pub struct EmptyBudget;

#[cfg_attr(verus_only, verus_verify)]
impl AllocationLimits {
    /// Builds limits from the fields that are present
    ///
    /// # Errors
    ///
    /// Fails when both fields are missing
    pub const fn new(allocations: Option<u64>, bytes: Option<u64>) -> Result<Self, EmptyBudget> {
        match (allocations, bytes) {
            (Some(allocations), Some(bytes)) => Ok(Self(Bound::Both { allocations, bytes })),
            (Some(allocations), None) => Ok(Self(Bound::Allocations(allocations))),
            (None, Some(bytes)) => Ok(Self(Bound::Bytes(bytes))),
            (None, None) => Err(EmptyBudget),
        }
    }

    /// Returns the request limit, or `None` when requests are unlimited
    #[cfg_attr(verus_only, verus_spec(limit => ensures limit == proof::allocations(self)))]
    pub const fn allocations(self) -> Option<u64> {
        match self.0 {
            Bound::Allocations(allocations) | Bound::Both { allocations, .. } => Some(allocations),
            Bound::Bytes(_) => None,
        }
    }

    /// Returns the byte limit, or `None` when bytes are unlimited
    #[cfg_attr(verus_only, verus_spec(limit => ensures limit == proof::bytes(self)))]
    pub const fn bytes(self) -> Option<u64> {
        match self.0 {
            Bound::Bytes(bytes) | Bound::Both { bytes, .. } => Some(bytes),
            Bound::Allocations(_) => None,
        }
    }
}

/// Declared allocation policy, spelled as in the attribute
///
/// `no_alloc` and a budget of two zeros enforce the same thing but compare as different
/// declarations, so rewriting one as the other shows up in the expectation check
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "AllocationWire", into = "AllocationWire")]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum AllocationPolicy {
    /// No allocation claim
    Unlimited,
    /// `no_alloc`, which only the checker enforces
    None,
    /// `budget(allocations = ...)`, which only the checker enforces
    Requests(u64),
    /// `no_alloc(runtime)`, which the checker and a guard enforce
    GuardedNone,
    /// `budget(..., runtime)`, whose guard enforces a positive limit
    Guarded(AllocationLimits),
}

#[cfg_attr(verus_only, verus_verify)]
impl AllocationPolicy {
    /// Returns how this policy is checked
    #[cfg_attr(verus_only, verus_spec(mode => ensures
        (mode == AllocationCheckMode::StaticZeroAndRuntime ||
            mode == AllocationCheckMode::StaticZeroOnly) <==> proof::is_zero(self),
        mode == AllocationCheckMode::StaticZeroOnly <==> self is None || self == Self::Requests(0),
        mode == AllocationCheckMode::StaticLimitOnly <==> proof::judged_requests(self) is Some,
        mode == AllocationCheckMode::None <==> self is Unlimited,))]
    pub const fn check_mode(self) -> AllocationCheckMode {
        match self {
            Self::Unlimited => AllocationCheckMode::None,
            Self::None | Self::Requests(0) => AllocationCheckMode::StaticZeroOnly,
            Self::Requests(_) => AllocationCheckMode::StaticLimitOnly,
            Self::GuardedNone => AllocationCheckMode::StaticZeroAndRuntime,
            Self::Guarded(limits) => match (limits.allocations(), limits.bytes()) {
                (Some(0), _) | (_, Some(0)) => AllocationCheckMode::StaticZeroAndRuntime,
                _ => AllocationCheckMode::RuntimeOnly,
            },
        }
    }

    /// Returns the positive number of requests that the checker has to establish on every path
    ///
    /// A limit of zero is judged by the possible requests themselves, which need no count
    #[cfg_attr(verus_only, verus_spec(limit => ensures limit == proof::judged_requests(self)))]
    pub const fn judged_requests(self) -> Option<u64> {
        match self {
            Self::Requests(limit) if limit > 0 => Some(limit),
            _ => None,
        }
    }
}

// the variants are braced because serde ignores unknown fields on tagged unit variants
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum AllocationWire {
    Unlimited {},
    /// The kinds without a suffix had a guard before 0.6 and keep that meaning, so a reviewed file
    /// shows every contract that lost its guard
    #[serde(rename = "none")]
    GuardedNone {},
    #[serde(rename = "none-static-only")]
    None {},
    #[serde(rename = "limited-static-only")]
    Requests {
        allocations: u64,
    },
    #[serde(rename = "limited")]
    Guarded {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allocations: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bytes: Option<u64>,
    },
}

impl From<AllocationPolicy> for AllocationWire {
    fn from(policy: AllocationPolicy) -> Self {
        match policy {
            AllocationPolicy::Unlimited => Self::Unlimited {},
            AllocationPolicy::None => Self::None {},
            AllocationPolicy::Requests(allocations) => Self::Requests { allocations },
            AllocationPolicy::GuardedNone => Self::GuardedNone {},
            AllocationPolicy::Guarded(limits) => Self::Guarded {
                allocations: limits.allocations(),
                bytes: limits.bytes(),
            },
        }
    }
}

impl TryFrom<AllocationWire> for AllocationPolicy {
    type Error = EmptyBudget;

    fn try_from(wire: AllocationWire) -> Result<Self, Self::Error> {
        match wire {
            AllocationWire::Unlimited {} => Ok(Self::Unlimited),
            AllocationWire::None {} => Ok(Self::None),
            AllocationWire::Requests { allocations } => Ok(Self::Requests(allocations)),
            AllocationWire::GuardedNone {} => Ok(Self::GuardedNone),
            AllocationWire::Guarded { allocations, bytes } => {
                AllocationLimits::new(allocations, bytes).map(Self::Guarded)
            }
        }
    }
}

/// How the allocation policy of a root is checked
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(verus_only, derive(StructuralEq))]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum AllocationCheckMode {
    /// Nothing is claimed or checked
    None,
    /// A zero limit rejects potential allocation statically and is also measured at runtime
    StaticZeroAndRuntime,
    /// Only the checker rejects potential allocation
    StaticZeroOnly,
    /// Only the checker compares the bound on every path with a positive limit
    StaticLimitOnly,
    /// Positive limits are only measured at runtime
    RuntimeOnly,
}

#[cfg_attr(verus_only, verus_verify)]
impl AllocationCheckMode {
    /// Whether a possible heap request violates the declaration
    #[cfg_attr(verus_only, verus_spec(zero => ensures
        zero <==> self == Self::StaticZeroAndRuntime || self == Self::StaticZeroOnly))]
    pub const fn checks_zero(self) -> bool {
        match self {
            Self::StaticZeroAndRuntime | Self::StaticZeroOnly => true,
            Self::None | Self::StaticLimitOnly | Self::RuntimeOnly => false,
        }
    }

    /// Whether a missing allocation fact leaves the declaration open
    #[cfg_attr(verus_only, verus_spec(needs => ensures
        needs <==> self == Self::StaticZeroAndRuntime || self == Self::StaticZeroOnly
            || self == Self::StaticLimitOnly))]
    pub const fn needs_facts(self) -> bool {
        match self {
            Self::StaticZeroAndRuntime | Self::StaticZeroOnly | Self::StaticLimitOnly => true,
            Self::None | Self::RuntimeOnly => false,
        }
    }

    /// Whether the macro adds a guard to the function
    pub const fn has_guard(self) -> bool {
        match self {
            Self::StaticZeroAndRuntime | Self::RuntimeOnly => true,
            Self::None | Self::StaticZeroOnly | Self::StaticLimitOnly => false,
        }
    }
}

parsed_string!(
    /// Token text normalized by the contract macro, compared verbatim during review
    Predicate,
    "condition text",
    |value| !value.is_empty() && value.trim() == value && !value.contains(char::is_control)
);

parsed_string!(
    /// One argument tuple for which the compiler evaluated the entry predicate to true
    InputExample,
    "input example",
    |value| value.starts_with('(') && value.ends_with(')') && !value.contains(char::is_control)
);

/// Run-time checks and whether a source policy accompanies them
#[derive(Debug, Default, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub enum Conditions {
    /// Only the source policy
    #[default]
    None,
    /// The source policy also applies
    WithSource(std::sync::Arc<Predicates>),
    /// No source policy was requested
    Only(std::sync::Arc<Predicates>),
}

#[cfg_attr(verus_only, verus_verify)]
impl Clone for Conditions {
    #[cfg_attr(verus_only, verus_spec(result => ensures result == *self))]
    fn clone(&self) -> Self {
        match self {
            Self::None => Self::None,
            Self::Only(p) => Self::Only(p.clone()),
            Self::WithSource(p) => Self::WithSource(p.clone()),
        }
    }
}

/// At least one executable condition
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub enum Predicates {
    /// Check the inputs
    Requires(Predicate),
    /// Check the result
    Ensures(Predicate),
    /// Check both inputs and result
    Both(Predicate, Predicate),
}

impl Conditions {
    /// Returns the entry and exit expressions, in that order
    pub fn expressions(&self) -> (Option<&Predicate>, Option<&Predicate>) {
        match self {
            Self::None => (None, None),
            Self::WithSource(p) | Self::Only(p) => match &**p {
                Predicates::Requires(r) => (Some(r), None),
                Predicates::Ensures(e) => (None, Some(e)),
                Predicates::Both(r, e) => (Some(r), Some(e)),
            },
        }
    }
}

/// Inputs for which the executable must exclude a panic
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub enum PanicMode {
    /// Every input, including a failed entry check
    Always,
    /// Inputs that satisfy the entry check
    IfValid,
}

impl PanicMode {
    /// Spelling in the contract
    pub const fn name(self) -> &'static str {
        match self {
            Self::Always => "no_panic",
            Self::IfValid => "no_panic(if_valid)",
        }
    }
}

/// Declared upper bound of one root
///
/// Every source contract states its services and its allocation policy. Other claims are clauses
/// that a function asks for, so files list only the requested ones and a reader of another
/// version stops at a clause that it does not know
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "ContractWire", into = "ContractWire")]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct Contract {
    /// Conditions evaluated in the program
    pub conditions: Conditions,
    /// Services the root may use
    pub effects: ServiceSet,
    /// Allocations the root may make
    pub allocation: AllocationPolicy,
    /// Maximum logical copies on any execution prefix
    pub copies: Option<u64>,
    /// Require a successful charge on each reachable cycle
    pub steps: bool,
    /// Forbid every operation that can wait
    pub no_block: bool,
    /// Forbid every listed source of variation
    pub deterministic: bool,
    /// Maximum bytes of stack below a call, which only a finished executable can show
    pub stack: Option<u64>,
    /// Forbid every path to the start of a panic, which only a finished executable can show
    pub no_panic: Option<PanicMode>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ContractWire {
    #[serde(deserialize_with = "Option::deserialize")]
    effects: Option<ServiceSet>,
    allocation: AllocationPolicy,
    clauses: Vec<ClauseWire>,
}

// the variants are braced because serde ignores unknown fields on tagged unit variants
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum ClauseWire {
    Copies { limit: u64 },
    Steps {},
    NoBlock {},
    Deterministic {},
    Stack { limit: u64 },
    NoPanic {},
    NoPanicIfValid {},
    Requires { text: Predicate },
    Ensures { text: Predicate },
}

/// Clause that a contract lists more than once
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("clause `{0}` is listed more than once")]
pub struct DuplicateClause(&'static str);

/// Invalid combination of requests
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ClauseError {
    /// A clause occurs twice
    #[error(transparent)]
    Duplicate(#[from] DuplicateClause),
    /// Only executable conditions can omit effects
    #[error("only a contract with just requires or ensures can omit effects")]
    MissingEffects,
    /// The conditional panic clause needs the entry predicate of this same function
    #[error("no-panic-if-valid requires a requires clause")]
    MissingRequirement,
}

impl From<Contract> for ContractWire {
    fn from(contract: Contract) -> Self {
        let copies = contract.copies.map(|limit| ClauseWire::Copies { limit });
        let steps = contract.steps.then_some(ClauseWire::Steps {});
        let no_block = contract.no_block.then_some(ClauseWire::NoBlock {});
        let deterministic = contract
            .deterministic
            .then_some(ClauseWire::Deterministic {});
        let stack = contract.stack.map(|limit| ClauseWire::Stack { limit });
        let no_panic = contract.no_panic.map(|mode| match mode {
            PanicMode::Always => ClauseWire::NoPanic {},
            PanicMode::IfValid => ClauseWire::NoPanicIfValid {},
        });
        let (requires, ensures) = contract.conditions.expressions();

        Self {
            effects: contract.checks_source().then_some(contract.effects),
            allocation: contract.allocation,
            clauses: copies
                .into_iter()
                .chain(steps)
                .chain(no_block)
                .chain(deterministic)
                .chain(stack)
                .chain(no_panic)
                .chain(requires.cloned().map(|text| ClauseWire::Requires { text }))
                .chain(ensures.cloned().map(|text| ClauseWire::Ensures { text }))
                .collect(),
        }
    }
}

impl TryFrom<ContractWire> for Contract {
    type Error = ClauseError;

    fn try_from(wire: ContractWire) -> Result<Self, Self::Error> {
        let mut contract = Self {
            conditions: Conditions::None,
            effects: wire.effects.unwrap_or_default(),
            allocation: wire.allocation,
            copies: None,
            steps: false,
            no_block: false,
            deterministic: false,
            stack: None,
            no_panic: None,
        };
        let (mut requires, mut ensures) = (None, None);
        for clause in wire.clauses {
            let (name, is_repeated) = match clause {
                ClauseWire::Copies { limit } => {
                    ("copies", contract.copies.replace(limit).is_some())
                }
                ClauseWire::Steps {} => ("steps", std::mem::replace(&mut contract.steps, true)),
                ClauseWire::NoBlock {} => {
                    ("no-block", std::mem::replace(&mut contract.no_block, true))
                }
                ClauseWire::Deterministic {} => (
                    "deterministic",
                    std::mem::replace(&mut contract.deterministic, true),
                ),
                ClauseWire::Stack { limit } => ("stack", contract.stack.replace(limit).is_some()),
                ClauseWire::NoPanic {} => (
                    "no-panic",
                    contract.no_panic.replace(PanicMode::Always).is_some(),
                ),
                ClauseWire::NoPanicIfValid {} => (
                    "no-panic",
                    contract.no_panic.replace(PanicMode::IfValid).is_some(),
                ),
                ClauseWire::Requires { text } => ("requires", requires.replace(text).is_some()),
                ClauseWire::Ensures { text } => ("ensures", ensures.replace(text).is_some()),
            };
            if is_repeated {
                return Err(DuplicateClause(name).into());
            }
        }

        contract.with_conditions(wire.effects.is_some(), requires, ensures)
    }
}

impl Contract {
    /// Whether this declaration asks the driver to judge source operations
    #[cfg_attr(verus_only, verus_spec(checked => ensures checked == !(self.conditions is Only)))]
    pub const fn checks_source(&self) -> bool {
        !matches!(self.conditions, Conditions::Only(_))
    }

    fn with_conditions(
        mut self,
        source: bool,
        requires: Option<Predicate>,
        ensures: Option<Predicate>,
    ) -> Result<Self, ClauseError> {
        if self.no_panic == Some(PanicMode::IfValid) && requires.is_none() {
            return Err(ClauseError::MissingRequirement);
        }
        let predicates = match (requires, ensures) {
            (Some(r), Some(e)) => Predicates::Both(r, e),
            (Some(r), None) => Predicates::Requires(r),
            (None, Some(e)) => Predicates::Ensures(e),
            (None, None) if source => return Ok(self),
            (None, None) => return Err(ClauseError::MissingEffects),
        };
        self.conditions = if source {
            Conditions::WithSource(predicates.into())
        } else if self.effects.is_empty()
            && self.allocation == AllocationPolicy::Unlimited
            && self.copies.is_none()
            && !self.steps
            && !self.no_block
            && !self.deterministic
            && self.executable_clause().is_none()
        {
            Conditions::Only(predicates.into())
        } else {
            return Err(ClauseError::MissingEffects);
        };
        Ok(self)
    }
}

/// Identifies clauses that need a finished executable
impl Contract {
    /// Name of the first clause that only a finished executable can answer
    pub fn executable_clause(&self) -> Option<&'static str> {
        if self.stack.is_some() {
            Some("stack")
        } else {
            self.no_panic.map(PanicMode::name)
        }
    }
}

/// Writes the contract the way the attribute spells it
impl Display for Contract {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let mut budget = Vec::new();
        let services = self.effects.iter().map(Service::as_str).collect::<Vec<_>>();
        if self.checks_source() {
            write!(f, "effects({})", services.join(", "))?;
        }
        match self.allocation {
            AllocationPolicy::Unlimited => {}
            AllocationPolicy::None => f.write_str(", no_alloc")?,
            AllocationPolicy::Requests(limit) => budget.push(format!("allocations = {limit}")),
            AllocationPolicy::GuardedNone => f.write_str(", no_alloc(runtime)")?,
            AllocationPolicy::Guarded(limits) => {
                budget.extend(limits.allocations().map(|n| format!("allocations = {n}")));
                budget.extend(limits.bytes().map(|n| format!("bytes = {n}")));
            }
        }
        match self.copies {
            Some(0) => f.write_str(", no_copy")?,
            Some(limit) => budget.push(format!("copies = {limit}")),
            None => {}
        }
        budget.extend(self.stack.map(|limit| format!("stack = {limit}")));
        if let AllocationPolicy::Guarded(_) = self.allocation {
            budget.push("runtime".to_owned());
        }
        if !budget.is_empty() {
            write!(f, ", budget({})", budget.join(", "))?;
        }
        if self.steps {
            f.write_str(", steps")?;
        }
        if self.no_block {
            f.write_str(", no_block")?;
        }
        if self.deterministic {
            f.write_str(", deterministic")?;
        }
        if let Some(mode) = self.no_panic {
            write!(f, ", {}", mode.name())?;
        }
        let (requires, ensures) = self.conditions.expressions();
        let mut sep = if self.checks_source() { ", " } else { "" };
        for (name, text) in [("requires", requires), ("ensures", ensures)] {
            if let Some(text) = text {
                write!(f, "{sep}{name}({text})")?;
                sep = ", ";
            }
        }

        Ok(())
    }
}

/// Fields of one marker attribute as written, before validation
///
/// The driver rejects missing, repeated and unknown fields while it reads the attribute
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkerRecord {
    /// No request for source checks
    pub run_time_only: bool,
    /// Normalized entry condition
    pub requires: Option<String>,
    /// Normalized exit condition
    pub ensures: Option<String>,
    /// Value of `schema`
    pub schema: u64,
    /// Names inside `effects(...)`
    pub effects: Vec<String>,
    /// Value of `alloc`
    pub alloc: String,
    /// Value of `allocations`, when present
    pub allocations: Option<u64>,
    /// Value of `bytes`, when present
    pub bytes: Option<u64>,
    /// Presence of `steps`
    pub steps: bool,
    /// Presence of `no_block`
    pub no_block: bool,
    /// Presence of `deterministic`
    pub deterministic: bool,
    /// Value of `copies`, when present
    pub copies: Option<u64>,
    /// Value of `stack`, when present
    pub stack: Option<u64>,
    /// Presence of `no_panic`
    pub no_panic: Option<PanicMode>,
}

/// Marker attribute that does not describe a contract
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MarkerError {
    /// A combination that the attribute cannot emit
    #[error(transparent)]
    Clauses(#[from] ClauseError),
    /// The macro and checker versions do not match
    #[error("marker schema {0} is not supported, expected {MARKER_SCHEMA}")]
    Schema(u64),
    /// An effect name is not a service
    #[error(transparent)]
    Service(#[from] InvalidValue),
    /// An effect name is repeated
    #[error(transparent)]
    DuplicateService(#[from] DuplicateService),
    /// The allocation kind is unknown
    #[error("allocation kind `{0}` is not supported")]
    AllocationKind(String),
    /// A kind without limits has a numeric field
    #[error("allocation kind `{0}` cannot have numeric limits")]
    UnexpectedLimits(String),
    /// A limited kind has no numeric field
    #[error(transparent)]
    EmptyBudget(#[from] EmptyBudget),
}

impl TryFrom<MarkerRecord> for Contract {
    type Error = MarkerError;

    fn try_from(record: MarkerRecord) -> Result<Self, Self::Error> {
        if record.schema != MARKER_SCHEMA {
            return Err(MarkerError::Schema(record.schema));
        }

        let services = record
            .effects
            .iter()
            .map(|name| name.parse())
            .collect::<Result<Vec<Service>, _>>()?;
        let effects = ServiceSet::try_from(services)?;

        let has_limits = record.allocations.is_some() || record.bytes.is_some();
        let allocation = match record.alloc.as_str() {
            "unlimited" | "none" | "none-static-only" if has_limits => {
                return Err(MarkerError::UnexpectedLimits(record.alloc));
            }
            "unlimited" => AllocationPolicy::Unlimited,
            "none" => AllocationPolicy::GuardedNone,
            "none-static-only" => AllocationPolicy::None,
            "limited-static-only" => match (record.allocations, record.bytes) {
                (Some(limit), None) => AllocationPolicy::Requests(limit),
                (_, Some(_)) => return Err(MarkerError::UnexpectedLimits(record.alloc)),
                (None, None) => return Err(EmptyBudget.into()),
            },
            "limited" => {
                AllocationPolicy::Guarded(AllocationLimits::new(record.allocations, record.bytes)?)
            }
            _ => return Err(MarkerError::AllocationKind(record.alloc)),
        };

        let contract = Self {
            conditions: Conditions::None,
            effects,
            allocation,
            copies: record.copies,
            steps: record.steps,
            no_block: record.no_block,
            deterministic: record.deterministic,
            stack: record.stack,
            no_panic: record.no_panic,
        };
        Ok(contract.with_conditions(
            !record.run_time_only,
            record.requires.map(Predicate::try_from).transpose()?,
            record.ensures.map(Predicate::try_from).transpose()?,
        )?)
    }
}

/// Kind of a selected Cargo target
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum TargetKind {
    /// Library target
    Lib,
    /// Binary target
    Bin,
}

/// The single Cargo target under analysis
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct Target {
    /// Library or binary
    pub kind: TargetKind,
    /// Cargo target name
    pub name: TargetName,
}

/// Cargo profile of the analyzed build
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum Profile {
    /// Default development profile
    Dev,
    /// `--release`
    Release,
}

/// Enabled features of the selected package in sorted order
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(try_from = "Vec<FeatureName>", into = "Vec<FeatureName>")]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct FeatureSet(BTreeSet<FeatureName>);

impl FeatureSet {
    /// Iterates in sorted order
    pub fn iter(&self) -> impl Iterator<Item = &FeatureName> {
        self.0.iter()
    }
}

/// Feature that a list names more than once
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("feature `{0}` is listed more than once")]
pub struct DuplicateFeature(pub FeatureName);

impl TryFrom<Vec<FeatureName>> for FeatureSet {
    type Error = DuplicateFeature;

    fn try_from(features: Vec<FeatureName>) -> Result<Self, Self::Error> {
        let mut set = BTreeSet::new();
        for feature in features {
            if let Some(duplicate) = set.replace(feature) {
                return Err(DuplicateFeature(duplicate));
            }
        }

        Ok(Self(set))
    }
}

impl From<FeatureSet> for Vec<FeatureName> {
    fn from(features: FeatureSet) -> Self {
        features.0.into_iter().collect()
    }
}

/// Root and policy that a reviewer accepted
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "ExpectedRootWire", into = "ExpectedRootWire")]
pub struct ExpectedRoot {
    /// Path of the root
    pub path: RootPath,
    /// Exact declaration that the root must carry
    pub contract: Contract,
}

/// Reviewed inventory of one package, target and feature set
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "ExpectationWire", into = "ExpectationWire")]
pub struct ExpectationFile {
    package: PackageName,
    target: Target,
    features: FeatureSet,
    roots: Vec<ExpectedRoot>,
    must_finish: Option<Watch>,
}

/// Expectation file that cannot serve as an inventory
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ExpectationError {
    /// The file has another version
    #[error(
        "expectation schema {0} is not supported, expected {EXPECTATION_SCHEMA}. `cargo bloodlust review` updates the file"
    )]
    Schema(u32),
    /// The file names no root and no value that must be finished
    #[error("an expectation file needs at least one root or a `must_finish` list")]
    NoRoots,
    /// A root is listed twice
    #[error("root `{0}` is listed more than once")]
    DuplicateRoot(RootPath),
    /// A root repeats a clause
    #[error("root `{0}`: {1}")]
    DuplicateClause(RootPath, ClauseError),
}

impl ExpectationFile {
    /// Builds an inventory, keeping the order of `roots`
    ///
    /// # Errors
    ///
    /// Fails when there is nothing to expect or `roots` repeats a path
    pub fn new(
        package: PackageName,
        target: Target,
        features: FeatureSet,
        roots: Vec<ExpectedRoot>,
        must_finish: Option<Watch>,
    ) -> Result<Self, ExpectationError> {
        if roots.is_empty() && must_finish.is_none() {
            return Err(ExpectationError::NoRoots);
        }

        let mut seen = BTreeSet::new();
        for root in &roots {
            if !seen.insert(&root.path) {
                return Err(ExpectationError::DuplicateRoot(root.path.clone()));
            }
        }

        Ok(Self {
            package,
            target,
            features,
            roots,
            must_finish,
        })
    }

    /// Reads a file, and names another version before any other mistake in it
    ///
    /// # Errors
    ///
    /// Fails when the file has another schema or does not describe a valid inventory
    pub fn parse(file: &[u8]) -> serde_json::Result<Self> {
        #[derive(Deserialize)]
        struct Version {
            #[serde(rename = "schema")]
            _schema: ExpectationSchema,
        }

        // the version can stand behind the fields that it explains
        serde_json::from_slice::<Version>(file)?;

        serde_json::from_slice(file)
    }

    /// Returns the selected package
    pub const fn package(&self) -> &PackageName {
        &self.package
    }

    /// Returns the selected target
    pub const fn target(&self) -> &Target {
        &self.target
    }

    /// Returns the exact enabled features
    pub const fn features(&self) -> &FeatureSet {
        &self.features
    }

    /// Returns the roots without repeated paths, which can only be none next to [`Self::must_finish`]
    pub fn roots(&self) -> &[ExpectedRoot] {
        &self.roots
    }

    /// Returns the values that the crate-wide check follows, or `None` without that check
    pub const fn must_finish(&self) -> Option<&Watch> {
        self.must_finish.as_ref()
    }
}

/// Version field that only accepts [`EXPECTATION_SCHEMA`]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct ExpectationSchema;

impl From<ExpectationSchema> for u32 {
    fn from(_: ExpectationSchema) -> Self {
        EXPECTATION_SCHEMA
    }
}

impl TryFrom<u32> for ExpectationSchema {
    type Error = ExpectationError;

    fn try_from(schema: u32) -> Result<Self, Self::Error> {
        if schema == EXPECTATION_SCHEMA {
            Ok(Self)
        } else {
            Err(ExpectationError::Schema(schema))
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpectationWire {
    schema: ExpectationSchema,
    package: PackageName,
    target: Target,
    features: FeatureSet,
    roots: Vec<ExpectedRoot>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    must_finish: Option<Watch>,
}

/// Reads a field that is present, where null is a mistake
pub(crate) fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpectedRootWire {
    path: RootPath,
    #[serde(deserialize_with = "Option::deserialize")]
    effects: Option<ServiceSet>,
    allocation: AllocationPolicy,
    clauses: Vec<ClauseWire>,
}

impl From<ExpectedRoot> for ExpectedRootWire {
    fn from(ExpectedRoot { path, contract }: ExpectedRoot) -> Self {
        let ContractWire {
            effects,
            allocation,
            clauses,
        } = contract.into();

        Self {
            path,
            effects,
            allocation,
            clauses,
        }
    }
}

impl TryFrom<ExpectedRootWire> for ExpectedRoot {
    type Error = ExpectationError;

    fn try_from(root: ExpectedRootWire) -> Result<Self, Self::Error> {
        let contract = Contract::try_from(ContractWire {
            effects: root.effects,
            allocation: root.allocation,
            clauses: root.clauses,
        });
        match contract {
            Ok(contract) => Ok(Self {
                path: root.path,
                contract,
            }),
            Err(clause) => Err(ExpectationError::DuplicateClause(root.path, clause)),
        }
    }
}

impl From<ExpectationFile> for ExpectationWire {
    fn from(file: ExpectationFile) -> Self {
        Self {
            schema: ExpectationSchema,
            package: file.package,
            target: file.target,
            features: file.features,
            roots: file.roots,
            must_finish: file.must_finish,
        }
    }
}

impl TryFrom<ExpectationWire> for ExpectationFile {
    type Error = ExpectationError;

    fn try_from(wire: ExpectationWire) -> Result<Self, Self::Error> {
        Self::new(
            wire.package,
            wire.target,
            wire.features,
            wire.roots,
            wire.must_finish,
        )
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, from_str, from_value, json, to_value};

    use super::{
        AllocationCheckMode, AllocationLimits, AllocationPolicy, Contract, EmptyBudget,
        ExpectationFile, MarkerError, MarkerRecord, PanicMode, Service, ServiceSet,
    };

    const FRAME_DEMO: &str = include_str!("../../fixtures/frame-demo/expect.json");

    #[test]
    fn frame_demo_expectations_round_trip() {
        let original: Value = from_str(FRAME_DEMO).unwrap();
        let file: ExpectationFile = from_str(FRAME_DEMO).unwrap();

        assert_eq!(file.roots().len(), 3);
        assert_eq!(
            file.roots()[2].contract.allocation,
            AllocationPolicy::Guarded(AllocationLimits::new(Some(4), Some(4096)).unwrap())
        );
        assert_eq!(to_value(&file).unwrap(), original);
    }

    #[test]
    fn invalid_expectations_are_rejected() {
        fn rejected(edit: impl FnOnce(&mut Value), message: &str) {
            let mut value: Value = from_str(FRAME_DEMO).unwrap();
            edit(&mut value);
            let error = from_value::<ExpectationFile>(value)
                .unwrap_err()
                .to_string();
            assert!(error.contains(message), "{error}");
        }

        rejected(
            |v| v["roots"][0]["copies"] = json!(0),
            "unknown field `copies`",
        );
        rejected(
            |v| v["roots"][0]["clauses"] = json!([{"kind": "copies", "limit": null}]),
            "invalid type",
        );
        rejected(
            |v| v["roots"][0]["clauses"] = json!([{"kind": "copies"}]),
            "missing field `limit`",
        );
        rejected(
            |v| v["roots"][0]["clauses"] = json!([{"kind": "steps"}, {"kind": "steps"}]),
            "root `crate::draw`: clause `steps` is listed more than once",
        );
        rejected(
            |v| v["roots"][0]["clauses"] = json!([{"kind": "no-unwind"}]),
            "unknown variant `no-unwind`",
        );
        rejected(
            |v| {
                v["roots"][0].as_object_mut().unwrap().remove("clauses");
            },
            "missing field `clauses`",
        );
        rejected(
            |v| v["roots"][0]["effects"] = Value::Null,
            "only a contract with just",
        );
        for clause in [
            json!({"kind":"stack","limit":0}),
            json!({"kind":"no-panic"}),
        ] {
            rejected(
                |v| {
                    v["roots"][0]["effects"] = Value::Null;
                    v["roots"][0]["allocation"] = json!({"kind":"unlimited"});
                    v["roots"][0]["clauses"] = json!([
                        clause, {"kind":"requires","text":"true"}
                    ]);
                },
                "only a contract with just",
            );
        }
        rejected(
            |v| v["roots"][0]["clauses"] = json!([{"kind":"ensures","text":" "}]),
            "not a valid condition text",
        );
        rejected(
            |v| {
                v["roots"][0]["clauses"] =
                    json!([{"kind":"requires","text":"true"},{"kind":"requires","text":"false"}])
            },
            "listed more than once",
        );
        rejected(
            |v| v["roots"][0]["clauses"] = json!([{"kind":"no-panic-if-valid"}]),
            "requires a requires clause",
        );
        rejected(
            |v| {
                v["roots"][0]["clauses"] = json!([{"kind":"no-panic"},{"kind":"no-panic-if-valid"}])
            },
            "listed more than once",
        );
        rejected(|v| v["schema"] = json!(1), "schema 1");
        rejected(|v| v["schema"] = json!(3), "schema 3");
        rejected(|v| v["extra"] = json!(1), "unknown field `extra`");
        rejected(|v| v["roots"] = json!([]), "at least one root");
        rejected(
            |v| v["roots"][1]["path"] = json!("crate::draw"),
            "`crate::draw` is listed more than once",
        );
        rejected(|v| v["roots"][0]["path"] = json!("draw"), "root path");
        rejected(
            |v| v["roots"][0]["path"] = json!("crate::{impl# Port}::read"),
            "root path",
        );
        rejected(
            |v| v["roots"][0]["path"] = json!("crate::read<T, const >"),
            "root path",
        );
        rejected(
            |v| v["roots"][0]["effects"] = json!(["fs", "fs"]),
            "`fs` is listed more than once",
        );
        rejected(
            |v| v["roots"][0]["allocation"] = json!({"kind": "limited"}),
            "needs `allocations`",
        );
        rejected(
            |v| v["roots"][0]["allocation"] = json!({"kind": "none", "bytes": 1}),
            "unknown field `bytes`",
        );
        rejected(
            |v| v["roots"][0]["allocation"] = json!({"kind": "none-static-only", "bytes": 0}),
            "unknown field `bytes`",
        );
        rejected(
            |v| v["roots"][0]["allocation"] = json!({"kind": "limited-static-only"}),
            "missing field `allocations`",
        );
        rejected(
            |v| {
                v["roots"][0]["allocation"] =
                    json!({"kind": "limited-static-only", "allocations": 1, "bytes": 0})
            },
            "unknown field `bytes`",
        );
    }

    #[test]
    fn service_sets_keep_canonical_order() {
        let set = ServiceSet::from_iter([Service::Process, Service::Clock, Service::Fs]);

        assert_eq!(to_value(set).unwrap(), json!(["fs", "clock", "process"]));
        assert_eq!(
            set.difference(ServiceSet::from_iter([Service::Clock])),
            ServiceSet::from_iter([Service::Fs, Service::Process])
        );
    }

    #[test]
    fn any_zero_limit_is_checked_statically() {
        let mode = |allocations, bytes| {
            AllocationPolicy::Guarded(AllocationLimits::new(allocations, bytes).unwrap())
                .check_mode()
        };

        assert_eq!(
            mode(Some(0), Some(9)),
            AllocationCheckMode::StaticZeroAndRuntime
        );
        assert_eq!(
            mode(None, Some(0)),
            AllocationCheckMode::StaticZeroAndRuntime
        );
        assert_eq!(mode(Some(1), None), AllocationCheckMode::RuntimeOnly);

        for (policy, mode, limit) in [
            (
                AllocationPolicy::None,
                AllocationCheckMode::StaticZeroOnly,
                None,
            ),
            (
                AllocationPolicy::Requests(0),
                AllocationCheckMode::StaticZeroOnly,
                None,
            ),
            (
                AllocationPolicy::Requests(1),
                AllocationCheckMode::StaticLimitOnly,
                Some(1),
            ),
            (
                AllocationPolicy::GuardedNone,
                AllocationCheckMode::StaticZeroAndRuntime,
                None,
            ),
        ] {
            assert_eq!(policy.check_mode(), mode);
            assert_eq!(policy.judged_requests(), limit);
            assert_eq!(
                policy.check_mode().has_guard(),
                mode == AllocationCheckMode::StaticZeroAndRuntime
            );
        }
    }

    #[test]
    fn markers_become_contracts_or_specific_errors() {
        let record = |effects: &[&str], alloc: &str, allocations, bytes| MarkerRecord {
            run_time_only: false,
            requires: None,
            ensures: None,
            schema: 2,
            effects: effects.iter().map(|name| (*name).to_owned()).collect(),
            alloc: alloc.to_owned(),
            allocations,
            bytes,
            copies: None,
            steps: false,
            no_block: false,
            deterministic: false,
            stack: None,
            no_panic: None,
        };

        assert_eq!(
            Contract::try_from(record(&["clock"], "limited", None, Some(8))),
            Ok(Contract {
                conditions: Default::default(),
                copies: None,
                steps: false,
                no_block: false,
                deterministic: false,
                stack: None,
                no_panic: None,
                effects: ServiceSet::from_iter([Service::Clock]),
                allocation: AllocationPolicy::Guarded(
                    AllocationLimits::new(None, Some(8)).unwrap()
                ),
            })
        );
        assert_eq!(
            Contract::try_from(record(&[], "none", Some(0), None)),
            Err(MarkerError::UnexpectedLimits("none".to_owned()))
        );
        assert_eq!(
            Contract::try_from(record(&[], "none-static-only", None, Some(0))),
            Err(MarkerError::UnexpectedLimits("none-static-only".to_owned()))
        );
        assert_eq!(
            Contract::try_from(record(&[], "limited", None, None)),
            Err(MarkerError::EmptyBudget(EmptyBudget))
        );
        assert_eq!(
            Contract::try_from(record(&[], "limited-static-only", None, None)),
            Err(MarkerError::EmptyBudget(EmptyBudget))
        );
        for allocations in [None, Some(1)] {
            assert_eq!(
                Contract::try_from(record(&[], "limited-static-only", allocations, Some(8))),
                Err(MarkerError::UnexpectedLimits(
                    "limited-static-only".to_owned()
                ))
            );
        }
        for (kind, limit, allocation) in [
            ("none", None, AllocationPolicy::GuardedNone),
            ("none-static-only", None, AllocationPolicy::None),
            (
                "limited-static-only",
                Some(3),
                AllocationPolicy::Requests(3),
            ),
        ] {
            let contract = Contract::try_from(record(&[], kind, limit, None)).unwrap();
            assert_eq!(contract.allocation, allocation, "{kind}");
        }
        assert_eq!(
            Contract::try_from(MarkerRecord {
                schema: 1,
                ..record(&[], "none", None, None)
            }),
            Err(MarkerError::Schema(1))
        );
    }

    #[test]
    fn contracts_list_only_requested_clauses() {
        let contract = Contract {
            conditions: Default::default(),
            effects: ServiceSet::from_iter([Service::Clock]),
            allocation: AllocationPolicy::Guarded(AllocationLimits::new(Some(2), None).unwrap()),
            copies: Some(1),
            steps: true,
            no_block: true,
            deterministic: true,
            stack: Some(512),
            no_panic: Some(PanicMode::Always),
        };
        let stored = json!({
            "effects": ["clock"],
            "allocation": {"kind": "limited", "allocations": 2},
            "clauses": [
                {"kind": "copies", "limit": 1},
                {"kind": "steps"},
                {"kind": "no-block"},
                {"kind": "deterministic"},
                {"kind": "stack", "limit": 512},
                {"kind": "no-panic"},
            ],
        });

        assert_eq!(to_value(&contract).unwrap(), stored);
        assert_eq!(from_value::<Contract>(stored).unwrap(), contract);
        assert_eq!(
            contract.to_string(),
            "effects(clock), budget(allocations = 2, copies = 1, stack = 512, runtime), steps, no_block, deterministic, no_panic"
        );
        let plain = Contract {
            conditions: Default::default(),
            effects: ServiceSet::EMPTY,
            allocation: AllocationPolicy::None,
            copies: Some(0),
            steps: false,
            no_block: false,
            deterministic: false,
            stack: None,
            no_panic: None,
        };
        assert_eq!(plain.to_string(), "effects(), no_alloc, no_copy");

        let limited = Contract {
            allocation: AllocationPolicy::Requests(3),
            copies: Some(2),
            ..plain
        };
        assert_eq!(
            limited.to_string(),
            "effects(), budget(allocations = 3, copies = 2)"
        );
        assert_eq!(
            to_value(&limited).unwrap()["allocation"],
            json!({"kind": "limited-static-only", "allocations": 3})
        );
    }
}
