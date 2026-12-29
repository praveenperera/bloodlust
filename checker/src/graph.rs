//! Owned call graph handed from the compiler driver to the analysis
//!
//! The driver interns one node per resolved function instance, then describes it exactly once. A
//! node without a description cannot reach the analysis

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    num::{NonZeroU32, NonZeroU64},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;
#[cfg(verus_only)]
use vstd::{prelude::*, std_specs::iter::IteratorSpec};

#[cfg(verus_only)]
use crate::{
    policy,
    report::proof::{is_found, is_violation, lemma_found_longer},
};
use crate::{
    policy::{Contract, RootPath, RuleId, Service, ServiceSet},
    report::{
        DiagnosticCode, Evidence, Finding, Inferred, LimitPlaces, RootReport, Violation, Witness,
        WitnessStep,
    },
};

#[cfg(not(verus_only))]
mod direct;
pub mod duty;
#[cfg(not(verus_only))]
pub use direct::explain;
#[cfg(verus_only)]
pub mod proof;

#[cfg(verus_only)]
verus! {
    broadcast use {
        vstd::std_specs::btree::group_btree_axioms,
        vstd::set::group_set_lemmas,
    };
}

/// Largest number of instances the driver expands in one run
pub const MAX_INSTANCES: usize = 50_000;

/// Largest number of edges the driver records in one run
pub const MAX_EDGES: usize = 250_000;

/// Position in a source file, counted from one
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct SourceLocation {
    /// File as named by the compiler
    pub file: String,
    /// Line number
    pub line: NonZeroU32,
    /// Column number
    pub column: NonZeroU32,
}

#[cfg_attr(verus_only, verus_spec(result => ensures result is Some == site is Some, proof::at_location(site, result)))]
fn location(site: Option<&Site>) -> Option<SourceLocation> {
    Some(site?.location.clone())
}

/// Identity assigned by the driver to a call or operation before generic substitution
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(verus_only, verus_verify)]
pub struct PlaceId(pub usize);

/// A call or operation with a source position
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct Site {
    /// The original span and what is called there, shared across concrete instances
    pub id: PlaceId,
    /// Position a reader can find in the source
    pub location: SourceLocation,
}

/// Dimension that a missing fact can affect
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(verus_only, derive(StructuralEq))]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum UnknownDimension {
    /// Only services
    Effects,
    /// Only allocation
    Allocation,
    /// Only waiting
    Waiting,
    /// Only sources of variation
    Variation,
    /// Everything that a contract can ask about the reachable operations
    All,
}

/// Why a fact could not be established
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(verus_only, derive(StructuralEq))]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum UnknownReason {
    /// Call through a function pointer
    FunctionPointer,
    /// Call through a trait object
    DynamicDispatch,
    /// Foreign function without a rule
    RawFfi,
    /// Dependency body that is not available, and no rule covers the fact
    OpaqueDependency,
    /// Type parameter left unresolved at the call
    UnresolvedGeneric,
    /// Code passed to a caller's method could not be resolved
    HandedOver,
    /// Compiler intrinsic without a rule
    UnmodeledIntrinsic,
    /// Inlining removed a call that classification needed
    InlinedCallLoss,
    /// Expansion stopped at [`MAX_INSTANCES`] or [`MAX_EDGES`]
    ExpansionCap,
    /// Destructor that could not be resolved
    MissingDropGlue,
    /// Inline or global assembly
    InlineAssembly,
    /// Compiler-generated shim outside the supported set
    UnsupportedShim,
    /// Async or generator execution
    Coroutine,
    /// Work started on another thread or task
    TaskSpawn,
    /// Lazy thread-local initialization
    TlsInit,
    /// Native operation or compiler form outside the supported set
    UnsupportedOperation,
    /// Contract on an item that cannot be a root
    UnsupportedRoot,
}

#[cfg_attr(verus_only, verus_verify)]
impl UnknownReason {
    /// Returns whether the fact is unresolved (`BL201`) or the form is unsupported (`BL202`)
    #[cfg_attr(verus_only, verus_spec(code => ensures code == self.expected_code()))]
    pub const fn code(self) -> DiagnosticCode {
        match self {
            Self::FunctionPointer
            | Self::DynamicDispatch
            | Self::RawFfi
            | Self::OpaqueDependency
            | Self::UnresolvedGeneric
            | Self::HandedOver
            | Self::UnmodeledIntrinsic
            | Self::InlinedCallLoss
            | Self::ExpansionCap
            | Self::MissingDropGlue => DiagnosticCode::UnresolvedCall,
            Self::InlineAssembly
            | Self::UnsupportedShim
            | Self::Coroutine
            | Self::TaskSpawn
            | Self::TlsInit
            | Self::UnsupportedOperation
            | Self::UnsupportedRoot => DiagnosticCode::UnsupportedForm,
        }
    }
}

/// Fact that is missing, and what its absence can hide
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(verus_only, derive(StructuralEq))]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub struct Unknown {
    /// Why the fact is missing
    pub reason: UnknownReason,
    /// Dimension it can affect
    pub dimension: UnknownDimension,
}

/// Fact established at one place in a body
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, derive(StructuralEq))]
#[cfg_attr(verus_only, verus_verify)]
pub enum Fact {
    /// The operation can use a service
    Service(Service),
    /// The operation can request heap storage
    MayAllocate,
    /// The operation ends in the allocation error handler when an allocator has no storage left
    ///
    /// It holds for every allocator, so it says nothing about the heap
    MayExhaust,
    /// The operation can wait for a lock, another thread, a timer or I/O
    MayWait,
    /// The operation is a listed source of variation
    MayVary,
    /// The operation counts as a logical copy
    ///
    /// Control flow decides how often it runs, the graph only knows where it is
    MayCopy,
    /// The operation creates a step budget
    NewBudget,
    /// The operation can do something that was not established
    Unknown(Unknown),
}

/// Fact together with its evidence
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct Observation {
    /// What was established
    pub fact: Fact,
    /// Rule that classified the operation, when one did
    pub rule: Option<RuleId>,
    /// Operation as shown to a user, such as `std::time::Instant::now`
    pub operation: String,
    /// Where it happens, or `None` in generated code without a source position
    pub site: Option<Site>,
}

/// How control passes to a callee
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum EdgeKind {
    /// Ordinary call
    Call,
    /// Tail call
    TailCall,
    /// Destructor call
    Drop,
}

/// Whether an edge belongs to ordinary control flow
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum EdgePath {
    /// Reached without unwinding
    Normal,
    /// Reached while unwinding
    Cleanup,
}

/// Resolved call from one instance to another
///
/// A call that does not resolve is an [`Observation`] with [`Fact::Unknown`], never an edge
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct Edge {
    /// Called instance
    pub callee: NodeId,
    /// How control passes to it
    pub kind: EdgeKind,
    /// Ordinary or cleanup path
    pub path: EdgePath,
    /// Call site, or `None` in generated code without a source position
    pub site: Option<Site>,
}

/// Whether an operation can wait, for one that a rule describes in place of its body
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, derive(StructuralEq))]
#[cfg_attr(verus_only, verus_verify)]
pub enum Waiting {
    /// It returns without waiting for anything
    Never,
    /// It can wait, even if it usually does not
    Possible,
    /// Nobody reviewed it for this fact
    Unreviewed,
}

/// Fact that is missing when a rule hides a body and says nothing about waiting
#[cfg_attr(verus_only, verus_verify)]
pub const UNREVIEWED_WAIT: Unknown = Unknown {
    reason: UnknownReason::OpaqueDependency,
    dimension: UnknownDimension::Waiting,
};

/// Whether an operation is a source of variation, for one that a rule describes in place of its body
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_only, derive(StructuralEq))]
#[cfg_attr(verus_only, verus_verify)]
pub enum Variation {
    /// It shows nothing but its inputs
    Never,
    /// It is a listed source, whether or not a result depends on it
    Possible,
    /// Nobody reviewed it for this fact
    Unreviewed,
}

/// Fact that is missing when a rule hides a body and says nothing about variation
#[cfg_attr(verus_only, verus_verify)]
pub const UNREVIEWED_VARIATION: Unknown = Unknown {
    reason: UnknownReason::OpaqueDependency,
    dimension: UnknownDimension::Variation,
};

/// Facts of a reviewed operation, complete for services and allocation
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct ReviewedLeaf {
    /// Rule that holds the review
    pub rule: RuleId,
    /// Every service the operation can use
    pub services: ServiceSet,
    /// Whether the operation can request heap storage
    pub may_allocate: bool,
    /// Whether the operation can end in the allocation error handler
    pub may_exhaust: bool,
    /// Whether the operation can wait
    pub waiting: Waiting,
    /// Whether the operation is a source of variation
    pub variation: Variation,
}

/// How the behavior of an instance is known
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub enum NodeBody {
    /// Every reachable operation of the body was visited
    Analyzed {
        /// Facts of the body itself, in visit order
        observations: Vec<Observation>,
        /// Resolved calls, in visit order
        edges: Vec<Edge>,
    },
    /// A rule describes the operation completely, so its body was not visited
    Reviewed(ReviewedLeaf),
    /// The body was not visited and no rule is complete
    Opaque {
        /// What is known in spite of the missing body, such as an effectful foreign call
        known: Vec<Observation>,
        /// Why the rest is missing
        missing: Unknown,
    },
}

/// Handle of an instance in the [`GraphBuilder`] that issued it
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(verus_only, verus_verify)]
pub struct NodeId(usize);

impl NodeId {
    /// Returns the position of the node in [`Graph::nodes`]
    pub const fn index(self) -> usize {
        self.0
    }
}

/// Where the body being inspected was defined
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[cfg_attr(verus_only, derive(StructuralEq))]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Serialize),
    verifier::external_derive(Deserialize)
)]
pub enum Owner {
    /// Code of the crate under check, including callbacks
    Local,
    /// A reviewed library from the compiler's sysroot
    StandardLibrary,
    /// Any other external code
    Dependency,
}

/// Instance with a complete description
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct Node {
    /// Owner of the body, independent of the name and the concrete type arguments
    pub owner: Owner,
    /// Name for people only, which can repeat across instances
    pub label: String,
    /// How its behavior is known
    pub body: NodeBody,
}

#[cfg_attr(verus_only, verus_verify)]
impl Node {
    /// Calls in the order they were found
    #[cfg_attr(verus_only, verus_spec(edges => ensures edges@ == proof::edges(*self)))]
    pub fn edges(&self) -> &[Edge] {
        match &self.body {
            NodeBody::Analyzed { edges, .. } => edges,
            NodeBody::Reviewed(_) | NodeBody::Opaque { .. } => &[],
        }
    }

    #[cfg_attr(verus_only, verus_spec(found => ensures found@ == proof::observations(*self)))]
    fn observations(&self) -> &[Observation] {
        match &self.body {
            NodeBody::Analyzed { observations, .. } => observations,
            NodeBody::Opaque { known, .. } => known,
            NodeBody::Reviewed(_) => &[],
        }
    }

    /// Lists every fact that the node itself establishes, in a stable order
    #[cfg_attr(verus_only, verus_spec(sources => ensures
        proof::has_observations(*self, sources@),
        self.body is Opaque ==> sources@.len() > proof::observations(*self).len(),
        forall|i: int| 0 <= i < sources@.len() ==> proof::describes(*self, i, #[trigger] sources@[i]),
        forall|i: int| 0 <= i < sources@.len() ==> proof::is_source(*self, #[trigger] sources@[i]),
        forall|fact: Fact| #[trigger] proof::establishes(*self, fact)
            ==> proof::is_listed(sources@, fact)))]
    pub fn sources(&self) -> Vec<Source<'_>> {
        let mut sources = Vec::new();
        #[cfg_attr(verus_only, verus_spec(iter => invariant
            sources@.len() == iter.index(),
            forall|i: int| 0 <= i < sources@.len() ==> proof::describes(*self, i, #[trigger] sources@[i]),
            forall|i: int| 0 <= i < sources@.len() ==>
                (#[trigger] sources@[i]).fact == proof::observations(*self)[i].fact && sources@[i].site == proof::site_ref(proof::observations(*self)[i].site),
        ))]
        for observation in self.observations() {
            sources.push(Source {
                fact: observation.fact,
                rule: observation.rule.as_ref(),
                operation: &observation.operation,
                site: observation.site.as_ref(),
            });
        }

        #[cfg(verus_only)]
        proof_decl! {
            let ghost seen = sources@;
            assert(proof::has_observations(*self, seen));
        }
        match &self.body {
            NodeBody::Analyzed { .. } => {}
            NodeBody::Reviewed(leaf) => {
                #[cfg(verus_only)]
                proof_decl! {
                    let ghost observed = sources@;
                    policy::proof::lemma_all_services();
                }
                #[cfg_attr(verus_only, verus_spec(iter => invariant
                    self.body == NodeBody::Reviewed(*leaf),
                    forall|i: int| 0 <= i < sources@.len() ==> proof::describes(*self, i, #[trigger] sources@[i]),
                    iter.seq() == Service::ALL@,
                    forall|i: int| 0 <= i < sources@.len() ==>
                        proof::is_source(*self, #[trigger] sources@[i]),
                    proof::has_observations(*self, sources@),
                    forall|k: int| 0 <= k < iter.index()
                        && policy::proof::lists(leaf.services, #[trigger] Service::ALL@[k])
                        ==> proof::is_listed(sources@, Fact::Service(Service::ALL@[k])),
                ))]
                for service in Service::ALL {
                    #[cfg(verus_only)]
                    proof_decl! { let ghost before = sources@; }
                    if leaf.services.contains(service) {
                        sources.push(self.as_source(Fact::Service(service), Some(&leaf.rule)));
                    }
                    #[cfg(verus_only)]
                    proof! {
                        proof::lemma_still_listed(before, sources@);
                        if policy::proof::lists(leaf.services, service) {
                            proof::lemma_last_is_listed(sources@);
                        }
                    }
                }
                #[cfg(verus_only)]
                proof! {
                    assert forall|service: Service| policy::proof::lists(leaf.services, service)
                        implies #[trigger] proof::is_listed(sources@, Fact::Service(service)) by {
                        let k = policy::proof::position(service);
                        assert(Service::ALL@[k] == service);
                    }
                }
                #[cfg(verus_only)]
                proof_decl! { let ghost with_services = sources@; }
                if leaf.may_allocate {
                    sources.push(self.as_source(Fact::MayAllocate, Some(&leaf.rule)));
                    #[cfg(verus_only)]
                    proof! { proof::lemma_last_is_listed(sources@); }
                }
                #[cfg(verus_only)]
                proof_decl! {
                    proof::lemma_still_listed(with_services, sources@);
                    let ghost with_allocation = sources@;
                }
                if leaf.may_exhaust {
                    sources.push(self.as_source(Fact::MayExhaust, Some(&leaf.rule)));
                    #[cfg(verus_only)]
                    proof! { proof::lemma_last_is_listed(sources@); }
                }
                #[cfg(verus_only)]
                proof_decl! {
                    proof::lemma_still_listed(with_allocation, sources@);
                    let ghost with_exhaustion = sources@;
                }
                let waiting = match leaf.waiting {
                    Waiting::Never => None,
                    Waiting::Possible => Some(Fact::MayWait),
                    Waiting::Unreviewed => Some(Fact::Unknown(UNREVIEWED_WAIT)),
                };
                if let Some(fact) = waiting {
                    sources.push(self.as_source(fact, Some(&leaf.rule)));
                    #[cfg(verus_only)]
                    proof! { proof::lemma_last_is_listed(sources@); }
                }
                #[cfg(verus_only)]
                proof_decl! {
                    proof::lemma_still_listed(with_exhaustion, sources@);
                    let ghost with_waiting = sources@;
                }
                let variation = match leaf.variation {
                    Variation::Never => None,
                    Variation::Possible => Some(Fact::MayVary),
                    Variation::Unreviewed => Some(Fact::Unknown(UNREVIEWED_VARIATION)),
                };
                if let Some(fact) = variation {
                    sources.push(self.as_source(fact, Some(&leaf.rule)));
                    #[cfg(verus_only)]
                    proof! { proof::lemma_last_is_listed(sources@); }
                }
                #[cfg(verus_only)]
                proof! { proof::lemma_still_listed(with_waiting, sources@); }
            }
            NodeBody::Opaque { missing, .. } => {
                sources.push(self.as_source(Fact::Unknown(*missing), None));
                #[cfg(verus_only)]
                proof! {
                    proof::lemma_last_is_listed(sources@);
                }
            }
        }

        #[cfg(verus_only)]
        proof! {
            assert forall|fact: Fact| #[trigger] proof::establishes(*self, fact) implies
                proof::is_listed(sources@, fact) by {
                proof::lemma_all_listed(*self, sources@, fact);
            }
        }

        sources
    }

    /// Finds an edge of a precomputed dependency route
    #[cfg_attr(verus_only, verus_spec(found =>
        requires exists|i: int| 0 <= i < proof::edges(*self).len() && (#[trigger] proof::edges(*self)[i]).callee.at() == next,
        ensures proof::edges(*self).contains(*found), found.callee.at() == next,))]
    fn edge_to(&self, next: usize) -> &Edge {
        #[cfg_attr(verus_only, verus_spec(iter => invariant
            proof::iterates(iter.seq(), proof::edges(*self)),
            forall|i: int| 0 <= i < iter.index() ==> (#[trigger] proof::edges(*self)[i]).callee.at() != next,
        ))]
        for edge in self.edges() {
            if edge.callee.0 == next {
                return edge;
            }
        }
        unreachable!("the reverse search follows actual calls")
    }

    /// Returns the first operation in this body that has the given fact
    #[cfg_attr(verus_only, verus_spec(found => ensures match found {
        Some(source) => source.fact == fact && proof::is_source(*self, source),
        None => !proof::establishes(*self, fact),
    }))]
    #[expect(
        clippy::manual_find,
        reason = "the proof needs the facts of the skipped prefix"
    )]
    fn source(&self, fact: Fact) -> Option<Source<'_>> {
        let sources = self.sources();
        #[cfg_attr(verus_only, verus_spec(iter => invariant
            iter.seq() == sources@,
            forall|i: int| 0 <= i < sources@.len() ==> proof::is_source(*self, #[trigger] sources@[i]),
            forall|i: int| 0 <= i < iter.index() ==> (#[trigger] sources@[i]).fact != fact,
        ))]
        for source in sources {
            if source.fact == fact {
                return Some(source);
            }
        }
        None
    }

    /// Describes the node as the operation, whose call site is already the last step of a witness
    #[cfg_attr(verus_only, verus_spec(source => ensures source.fact == fact, source.site is None, source.operation@ == self.label@))]
    fn as_source<'a>(&'a self, fact: Fact, rule: Option<&'a RuleId>) -> Source<'a> {
        Source {
            fact,
            rule,
            operation: &self.label,
            site: None,
        }
    }

    /// Lists the rule of every observation, or of the review
    ///
    /// A review counts once however many facts it holds, including none
    #[cfg_attr(verus_only, verus_verify(external))]
    fn rules(&self) -> impl Iterator<Item = &RuleId> {
        let review = match &self.body {
            NodeBody::Reviewed(leaf) => Some(&leaf.rule),
            NodeBody::Analyzed { .. } | NodeBody::Opaque { .. } => None,
        };

        self.observations()
            .iter()
            .filter_map(|observation| observation.rule.as_ref())
            .chain(review)
    }
}

/// Fact that a node establishes itself, borrowed with its evidence
#[derive(Clone, Copy)]
#[cfg_attr(verus_only, verus_verify)]
pub struct Source<'a> {
    /// Fact established here
    pub fact: Fact,
    /// Rule that established it, if any
    pub rule: Option<&'a RuleId>,
    /// Name of the operation
    pub operation: &'a String,
    /// Original place when the compiler supplied one
    pub site: Option<&'a Site>,
}

/// Contract function where a check starts
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct Root {
    /// Path from the crate root
    pub path: RootPath,
    /// Declared policy
    pub contract: Contract,
    /// Instance of the function
    pub entry: NodeId,
}

/// Graph in which every handle resolves and every node is described
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(verus_only, verus_verify)]
pub struct Graph {
    nodes: Vec<Node>,
    roots: Vec<Root>,
}

impl Graph {
    /// Returns the nodes in interning order
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// Returns the roots in discovery order, without repeated paths
    pub fn roots(&self) -> &[Root] {
        &self.roots
    }

    /// Reuses all nodes and their handles to judge another set of contracts
    ///
    /// Take each entry from the graph itself. A handle is a position, so one from another graph
    /// selects whatever function has that position here
    ///
    /// # Errors
    ///
    /// Rejects positions past the last node, dependency entries and duplicate paths
    pub fn with_roots(self, roots: Vec<Root>) -> Result<Self, GraphError> {
        GraphBuilder {
            nodes: self
                .nodes
                .into_iter()
                .map(|node| (node.label, Some(node.body), node.owner))
                .collect(),
            roots,
        }
        .finish()
    }
}

/// Graph that breaks the agreement between the driver and the analysis
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[cfg_attr(
    verus_only,
    verus_verify,
    verifier::external_derive(Display),
    verifier::external_derive(Error)
)]
pub enum GraphError {
    /// A node was interned but never described
    #[error("instance `{0}` was never described")]
    Undescribed(String),
    /// A node was described twice
    #[error("instance `{0}` was described more than once")]
    DescribedTwice(String),
    /// A handle points past the last node, so it belongs to another graph
    #[error("node {0} does not belong to this graph")]
    ForeignNode(usize),
    /// Only code of the checked crate can be a contract
    #[error("contract entry {0} is outside the crate")]
    ExternalEntry(usize),
    /// Two contract functions share a path
    #[error("root `{0}` was discovered more than once")]
    DuplicateRoot(RootPath),
}

/// Collects a graph while the driver walks compiler bodies
///
/// Intern an instance before walking it so that a recursive call finds the existing node
#[derive(Debug, Default)]
#[cfg_attr(verus_only, verus_verify)]
pub struct GraphBuilder {
    nodes: Vec<(String, Option<NodeBody>, Owner)>,
    roots: Vec<Root>,
}

#[cfg_attr(verus_only, verus_verify)]
impl GraphBuilder {
    /// Creates an empty builder
    pub const fn new() -> Self {
        Self {
            nodes: Vec::new(),
            roots: Vec::new(),
        }
    }

    /// Reserves the node of an instance
    ///
    /// The caller owns the map from compiler instance to node. Labels are never compared
    #[cfg_attr(verus_only, verus_spec(id => ensures
        id.at() == old(self).interned().len(),
        final(self).interned().len() == old(self).interned().len() + 1,
        final(self).interned().last().1 is None,
        final(self).interned().last().2 == owner,
        final(self).interned().drop_last() =~= old(self).interned(),
        final(self).pending_roots() == old(self).pending_roots()))]
    pub fn intern(&mut self, label: impl Into<String>, owner: Owner) -> NodeId {
        let id = NodeId(self.nodes.len());
        self.nodes.push((label.into(), None, owner));

        id
    }

    /// Describes an interned instance
    ///
    /// # Errors
    ///
    /// Fails when the node is foreign or already described
    #[cfg_attr(verus_only, verus_spec(described => ensures
        final(self).pending_roots() == old(self).pending_roots(),
        match described {
            Ok(()) => {
                &&& node.at() < old(self).interned().len()
                &&& old(self).interned()[node.at()].1 is None
                &&& final(self).interned() =~= old(self).interned().update(
                    node.at(), (old(self).interned()[node.at()].0, Some(body), old(self).interned()[node.at()].2))
            },
            Err(_) => {
                &&& final(self).interned() =~= old(self).interned()
                &&& node.at() >= old(self).interned().len()
                    || old(self).interned()[node.at()].1 is Some
            },
        }))]
    pub fn describe(&mut self, node: NodeId, body: NodeBody) -> Result<(), GraphError> {
        if node.0 >= self.nodes.len() {
            return Err(GraphError::ForeignNode(node.0));
        }
        let (label, slot, _) = &mut self.nodes[node.0];
        if slot.is_some() {
            return Err(GraphError::DescribedTwice(label.clone()));
        }
        *slot = Some(body);

        Ok(())
    }

    /// Adds a contract function
    #[cfg_attr(verus_only, verus_spec(
        ensures
            final(self).interned() == old(self).interned(),
            final(self).pending_roots() == old(self).pending_roots().push(root)))]
    pub fn add_root(&mut self, root: Root) {
        self.roots.push(root);
    }

    /// Checks the whole graph
    ///
    /// # Errors
    ///
    /// Fails on an undescribed node, a foreign handle or a repeated root path
    #[cfg_attr(verus_only, verus_spec(built => ensures match built {
        Ok(graph) => {
            &&& proof::is_complete(graph.all_nodes(), graph.all_roots())
            &&& graph.all_roots() == self.pending_roots()
            &&& proof::is_described(self.interned(), graph.all_nodes())
        },
        Err(_) => true,
    }))]
    pub fn finish(self) -> Result<Graph, GraphError> {
        let mut nodes = Vec::new();
        #[cfg(verus_only)]
        proof_decl! {
            let ghost interned = self.nodes@;
            let ghost roots = self.roots@;
        }
        #[cfg_attr(verus_only, verus_spec(iter => invariant
            iter.seq() == interned,
            nodes@.len() == iter.index(),
            forall|i: int| 0 <= i < nodes@.len() ==>
                #[trigger] interned[i] == (nodes@[i].label, Some(nodes@[i].body), nodes@[i].owner),
        ))]
        for (label, body, owner) in self.nodes {
            match body {
                Some(body) => nodes.push(Node { label, body, owner }),
                None => return Err(GraphError::Undescribed(label)),
            }
        }

        #[cfg_attr(verus_only, verus_spec(outer => invariant
            proof::iterates(outer.seq(), nodes@),
            forall|n: int, i: int| 0 <= n < outer.index() && 0 <= i < proof::edges(nodes@[n]).len()
                ==> (#[trigger] proof::edges(nodes@[n])[i]).callee.at() < nodes@.len(),
        ))]
        for node in &nodes {
            #[cfg_attr(verus_only, verus_spec(inner => invariant
                proof::iterates(inner.seq(), proof::edges(*node)),
                forall|i: int| 0 <= i < inner.index()
                    ==> (#[trigger] proof::edges(*node)[i]).callee.at() < nodes@.len(),
            ))]
            for edge in node.edges() {
                if edge.callee.0 >= nodes.len() {
                    return Err(GraphError::ForeignNode(edge.callee.0));
                }
            }
        }
        #[cfg_attr(verus_only, verus_spec(iter => invariant
            proof::iterates(iter.seq(), roots),
            forall|i: int| 0 <= i < iter.index()
                ==> (#[trigger] roots[i]).entry.at() < nodes@.len() && nodes@[roots[i].entry.at()].owner == Owner::Local,
        ))]
        for root in &self.roots {
            if root.entry.0 >= nodes.len() {
                return Err(GraphError::ForeignNode(root.entry.0));
            }
            if nodes[root.entry.0].owner != Owner::Local {
                return Err(GraphError::ExternalEntry(root.entry.0));
            }
        }

        let mut paths = BTreeSet::new();
        for root in &self.roots {
            if !paths.insert(&root.path) {
                return Err(GraphError::DuplicateRoot(root.path.clone()));
            }
        }

        Ok(Graph {
            nodes,
            roots: self.roots,
        })
    }
}

/// Returns the same facts used by [`analyze`], in node order, even without contracts
#[cfg_attr(verus_only, verus_spec(result =>
    requires proof::is_closed(graph.all_nodes()),
    ensures
        result@.len() == graph.all_nodes().len(),
        forall|n: int| 0 <= n < result@.len() ==> proof::is_exact(graph.all_nodes(), n, #[trigger] result@[n]),))]
pub fn summaries(graph: &Graph) -> Vec<Inferred> {
    let callers = callers(&graph.nodes);
    propagate(&graph.nodes, &callers)
}

/// Propagates facts to every root and judges each one against its contract
///
/// Reports follow the order of [`Graph::roots`], and the same graph always gives the same reports.
/// Each finding counts the distinct places to change in the checked crate
#[cfg_attr(verus_only, verus_spec(reports =>
    requires proof::is_complete(graph.all_nodes(), graph.all_roots()),
    ensures
        reports@.len() == graph.all_roots().len(),
        forall|i: int| 0 <= i < reports@.len() ==> proof::is_judged(
            graph.all_nodes(), graph.all_roots()[i], #[trigger] reports@[i]),))]
pub fn analyze(graph: &Graph) -> Vec<RootReport> {
    let callers = callers(&graph.nodes);
    let summaries = propagate(&graph.nodes, &callers);
    let mut cache = Vec::new();

    let mut reports = Vec::new();
    #[cfg_attr(verus_only, verus_spec(iter => invariant
        proof::is_complete(graph.all_nodes(), graph.all_roots()),
        proof::is_caller_list(graph.nodes@, callers@),
        proof::cache_ok(graph.nodes@, cache@),
        summaries@.len() == graph.nodes@.len(),
        forall|n: int| 0 <= n < summaries@.len()
            ==> proof::is_exact(graph.nodes@, n, #[trigger] summaries@[n]),
        reports@.len() == iter.index(),
        forall|i: int| 0 <= i < reports@.len() ==> proof::is_judged(
            graph.all_nodes(), graph.all_roots()[i], #[trigger] reports@[i]),
    ))]
    for root in &graph.roots {
        reports.push(judge(
            &graph.nodes,
            root,
            &summaries[root.entry.0],
            &callers,
            &mut cache,
        ));
    }

    reports
}

/// Computes everything that each node can do, itself or through its callees
///
/// A node is an instance with concrete types, so its summary does not depend on the caller and
/// every root can share it. Facts are only ever added, which ends the loop on a cycle too
#[cfg_attr(verus_only, verus_spec(summaries =>
    requires proof::is_closed(nodes@), proof::is_caller_list(nodes@, callers@),
    ensures
        summaries@.len() == nodes@.len(),
        forall|n: int| 0 <= n < nodes@.len() ==> proof::is_exact(nodes@, n, #[trigger] summaries@[n]),))]
fn propagate(nodes: &[Node], callers: &[Vec<usize>]) -> Vec<Inferred> {
    let mut summaries = Vec::new();
    let mut queue = VecDeque::new();
    #[cfg_attr(verus_only, verus_spec(iter => invariant
        summaries@.len() == iter.index(),
        queue@.len() == iter.index(),
        forall|n: int| 0 <= n < queue@.len() ==> #[trigger] queue@[n] == n,
        forall|n: int| 0 <= n < summaries@.len() ==> proof::is_own(nodes@[n], #[trigger] summaries@[n]),
    ))]
    for (index, node) in nodes.iter().enumerate() {
        summaries.push(local_facts(node));
        queue.push_back(index);
    }
    let mut is_queued = vec![true; nodes.len()];

    #[cfg(verus_only)]
    proof_decl! {
        let ghost universe = proof::all_unknowns(summaries@);
        let ghost mut pending = queue@;
        assert forall|n: int| 0 <= n < nodes@.len() implies
            (#[trigger] summaries@[n]).unknowns@.subset_of(universe) by {
            proof::lemma_all_unknowns(summaries@, n);
        }
        assert forall|n: int, fact: Fact| 0 <= n < nodes@.len()
            && #[trigger] proof::holds(summaries@[n], fact) implies proof::can(nodes@, n, fact) by {
            proof::lemma_own_fact(nodes@, n, fact);
        }
        assert forall|n: int| 0 <= n < nodes@.len() implies #[trigger] proof::waits(queue@, n) by {
            assert(queue@[n] == n);
        }
    }
    #[cfg_attr(verus_only, verus_spec(
        invariant
            proof::is_closed(nodes@),
            proof::is_caller_list(nodes@, callers@),
            is_queued@.len() == nodes@.len(),
            pending == queue@,
            proof::is_growing(nodes@, summaries@, universe),
            forall|k: int| 0 <= k < queue@.len() ==> #[trigger] queue@[k] < nodes@.len(),
            forall|n: int| 0 <= n < nodes@.len() && #[trigger] is_queued@[n]
                ==> proof::waits(queue@, n),
            forall|caller: int, callee: int| 0 <= caller < nodes@.len()
                && #[trigger] proof::calls(nodes@, caller, callee) && !is_queued@[callee]
                ==> proof::includes(summaries@[caller], summaries@[callee]),
        ensures queue@.len() == 0,
        decreases proof::total_room(universe, summaries@), queue@.len(),
    ))]
    while let Some(callee) = queue.pop_front() {
        is_queued[callee] = false;
        let summary = summaries[callee].clone();
        #[cfg(verus_only)]
        proof_decl! {
            assert(pending == seq![callee] + queue@);
            let ghost room = proof::total_room(universe, summaries@);
            let ghost waiting = queue@.len();
            assert forall|n: int| 0 <= n < nodes@.len() && #[trigger] is_queued@[n] implies
                proof::waits(queue@, n) by {
                proof::lemma_still_waiting(queue@, callee, n);
            }
        }
        #[cfg_attr(verus_only, verus_spec(iter => invariant
            proof::is_closed(nodes@),
            proof::is_caller_list(nodes@, callers@),
            callee < nodes@.len(),
            is_queued@.len() == nodes@.len(),
            proof::is_growing(nodes@, summaries@, universe),
            proof::is_same(summary, summaries@[callee as int]),
            proof::iterates(iter.seq(), callers@[callee as int]@),
            proof::is_sound(summary),
            forall|k: int| 0 <= k < queue@.len() ==> #[trigger] queue@[k] < nodes@.len(),
            forall|n: int| 0 <= n < nodes@.len() && #[trigger] is_queued@[n]
                ==> proof::waits(queue@, n),
            forall|caller: int, other: int| 0 <= caller < nodes@.len() && other != callee
                && #[trigger] proof::calls(nodes@, caller, other) && !is_queued@[other]
                ==> proof::includes(summaries@[caller], summaries@[other]),
            forall|k: int| 0 <= k < iter.index() ==>
                proof::includes(summaries@[#[trigger] callers@[callee as int]@[k] as int], summary),
            proof::total_room(universe, summaries@) < room
                || proof::total_room(universe, summaries@) == room && queue@.len() == waiting,
        ))]
        for &caller in &callers[callee] {
            #[cfg(verus_only)]
            proof_decl! {
                let ghost before = summaries@;
                let ghost waiting_before = queue@;
                let ghost queued_before = is_queued@;
                assert(callers@[callee as int]@[iter.index() as int] == caller);
                assert(proof::calls(nodes@, caller as int, callee as int));
            }
            let has_grown = absorb(&mut summaries[caller], &summary);
            #[cfg(verus_only)]
            proof! {
                proof::lemma_absorbed(nodes@, before, summaries@, caller as int, callee as int, summary, universe);
            }
            if has_grown && !is_queued[caller] {
                is_queued[caller] = true;
                queue.push_back(caller);
                #[cfg(verus_only)]
                proof! {
                    proof::lemma_waits_longer(waiting_before, caller, queue@);
                }
            }
            #[cfg(verus_only)]
            proof! {
                assert forall|a: int, other: int| 0 <= a < nodes@.len() && other != callee
                    && #[trigger] proof::calls(nodes@, a, other) && !is_queued@[other] implies
                    proof::includes(summaries@[a], summaries@[other]) by {
                    proof::lemma_callee_inside(nodes@, a, other);
                    assert(!queued_before[other]);
                    assert(proof::includes(before[a], before[other]));
                    assert(other == caller ==> proof::is_same(before[other], summaries@[other]));
                }
            }
        }
        #[cfg(verus_only)]
        proof! {
            assert forall|caller: int| 0 <= caller < nodes@.len()
                && #[trigger] proof::calls(nodes@, caller, callee as int) implies
                proof::includes(summaries@[caller], summaries@[callee as int]) by {
                assert(callers.len() <= usize::MAX);
                let i = choose|i: int| 0 <= i < proof::edges(nodes@[caller]).len()
                    && #[trigger] proof::edges(nodes@[caller])[i].callee.at() == callee;
                assert(callers@[callee as int]@.contains(caller as usize));
                let k = callers@[callee as int]@.index_of(caller as usize);
                assert(proof::includes(summaries@[callers@[callee as int]@[k] as int], summary));
            }
            pending = queue@;
        }
    }
    #[cfg(verus_only)]
    proof! {
        proof::lemma_fixed_is_exact(nodes@, summaries@);
    }

    summaries
}

/// Lists the callers of each node, once for every edge
#[cfg_attr(verus_only, verus_spec(callers =>
    requires proof::is_closed(nodes@),
    ensures proof::is_caller_list(nodes@, callers@),))]
fn callers(nodes: &[Node]) -> Vec<Vec<usize>> {
    let mut callers = vec![Vec::new(); nodes.len()];
    #[cfg_attr(verus_only, verus_spec(outer => invariant
        proof::is_closed(nodes@),
        proof::is_partial_caller_list(nodes@, callers@, outer.index(), 0),
    ))]
    for (caller, node) in nodes.iter().enumerate() {
        #[cfg_attr(verus_only, verus_spec(inner => invariant
            proof::is_closed(nodes@),
            caller < nodes@.len(),
            *node == nodes@[caller as int],
            proof::is_partial_caller_list(nodes@, callers@, caller as int, inner.index()),
        ))]
        for edge in node.edges() {
            #[cfg(verus_only)]
            proof_decl! { let ghost before = callers@; }
            callers[edge.callee.0].push(caller);
            #[cfg(verus_only)]
            proof! {
                proof::lemma_caller_added(nodes@, before, callers@, caller, inner.index());
            }
        }
    }

    callers
}

#[cfg_attr(verus_only, verus_spec(facts => ensures proof::is_own(*node, facts)))]
fn local_facts(node: &Node) -> Inferred {
    let mut facts = Inferred {
        effects: ServiceSet::EMPTY,
        may_allocate: false,
        may_wait: false,
        may_vary: false,
        unknowns: BTreeSet::new(),
    };
    #[cfg(verus_only)]
    proof! { proof::unknown_order(); }
    let sources = node.sources();
    #[cfg_attr(verus_only, verus_spec(iter => invariant
        proof::is_sound(facts),
        proof::iterates(iter.seq(), sources@),
        forall|fact: Fact| #[trigger] proof::holds(facts, fact) <==> proof::is_summarized(fact)
            && proof::is_listed(sources@.take(iter.index() as int), fact),
    ))]
    for source in &sources {
        #[cfg(verus_only)]
        proof! { proof::lemma_listed_next(sources@, iter.index() as int); }
        #[cfg(verus_only)]
        proof_decl! { let ghost before = facts; }
        match source.fact {
            Fact::Service(service) => {
                facts.effects.insert(service);
            }
            Fact::MayAllocate => facts.may_allocate = true,
            Fact::MayWait => facts.may_wait = true,
            Fact::MayVary => facts.may_vary = true,
            // no verdict follows from these alone, so `judge` looks for them from each root instead
            Fact::MayExhaust | Fact::MayCopy | Fact::NewBudget => {}
            Fact::Unknown(unknown) => {
                facts.unknowns.insert(unknown);
                #[cfg(verus_only)]
                proof! { assert(facts.unknowns@ =~= before.unknowns@.insert(unknown)); }
            }
        }
        #[cfg(verus_only)]
        proof! {
            assert(*source == sources@[iter.index() as int]);
            assert forall|fact: Fact| #[trigger] proof::holds(facts, fact) <==> proof::holds(before, fact)
                || fact == source.fact && proof::is_summarized(fact) by {
                match fact {
                    Fact::Unknown(u) => {
                        assert(facts.unknowns@.contains(u) <==> before.unknowns@.contains(u)
                            || fact == source.fact);
                    }
                    _ => {}
                }
            }
        }
    }
    #[cfg(verus_only)]
    proof! { assert(sources@.take(sources@.len() as int) == sources@); }

    facts
}

/// Adds the facts of a callee to its caller and returns whether any was new
#[cfg_attr(verus_only, verus_spec(has_grown =>
    requires
        proof::is_sound(*old(caller)),
        proof::is_sound(*callee),
    ensures
        proof::is_sound(*final(caller)),
        forall|fact: Fact| #[trigger] proof::holds(*final(caller), fact)
            <==> proof::holds(*old(caller), fact) || proof::holds(*callee, fact),
        !has_grown ==> proof::is_same(*old(caller), *final(caller)),
        proof::keeps(*old(caller), *final(caller)),
        has_grown ==> proof::gains(*old(caller), *final(caller)),))]
fn absorb(caller: &mut Inferred, callee: &Inferred) -> bool {
    let effects = caller.effects.union(callee.effects);
    let may_allocate = caller.may_allocate || callee.may_allocate;
    let may_wait = caller.may_wait || callee.may_wait;
    let may_vary = caller.may_vary || callee.may_vary;

    let mut has_grown = effects != caller.effects
        || may_allocate != caller.may_allocate
        || may_wait != caller.may_wait
        || may_vary != caller.may_vary;
    caller.effects = effects;
    caller.may_allocate = may_allocate;
    caller.may_wait = may_wait;
    caller.may_vary = may_vary;
    let unknowns = callee.unknowns.iter();
    #[cfg(verus_only)]
    proof! { proof::lemma_visits_set(unknowns.remaining(), callee.unknowns@); }
    #[cfg_attr(verus_only, verus_spec(iter => invariant
        proof::is_sound(*caller),
        caller.effects == effects,
        caller.may_allocate == may_allocate,
        caller.may_wait == may_wait,
        caller.may_vary == may_vary,
        proof::visits_set(iter.seq(), callee.unknowns@),
        forall|u: Unknown| #[trigger] caller.unknowns@.contains(u)
            <==> old(caller).unknowns@.contains(u) || proof::comes_before(iter.seq(), iter.index() as int, u),
        !has_grown ==> effects == old(caller).effects && may_allocate == old(caller).may_allocate
            && may_wait == old(caller).may_wait && may_vary == old(caller).may_vary
            && caller.unknowns@ == old(caller).unknowns@,
        has_grown ==> effects != old(caller).effects || may_allocate != old(caller).may_allocate
            || may_wait != old(caller).may_wait || may_vary != old(caller).may_vary
            || exists|u: Unknown| #[trigger] caller.unknowns@.contains(u) && !old(caller).unknowns@.contains(u),
    ))]
    for unknown in unknowns {
        #[cfg(verus_only)]
        proof_decl! {
            let ghost before = caller.unknowns@;
            proof::lemma_comes_next(iter.seq(), iter.index() as int);
        }
        if caller.unknowns.insert(*unknown) {
            has_grown = true;
        }
        #[cfg(verus_only)]
        proof! {
            assert(caller.unknowns@ =~= before.insert(*unknown));
            assert(caller.unknowns@.contains(*unknown));
        }
    }

    has_grown
}

#[cfg_attr(verus_only, verus_spec(report =>
    requires
        proof::is_closed(nodes@),
        root.entry.at() < nodes@.len(),
        proof::is_exact(nodes@, root.entry.at(), *inferred),
        nodes@[root.entry.at()].owner == Owner::Local,
        proof::is_caller_list(nodes@, callers@), proof::cache_ok(nodes@, old(cache)@),
    ensures proof::is_judged(nodes@, *root, report), proof::cache_ok(nodes@, final(cache)@),))]
fn judge(
    nodes: &[Node],
    root: &Root,
    inferred: &Inferred,
    callers: &[Vec<usize>],
    cache: &mut Vec<Routes>,
) -> RootReport {
    let reach = Reach::from_entry(nodes, root.entry);
    #[cfg(verus_only)]
    proof_decl! { let ghost given = *inferred; }
    let inferred = inferred.clone();
    #[cfg(verus_only)]
    proof! { assert(proof::is_same(inferred, given)); }
    let violations = Violation::all(&root.contract, &inferred);
    let listed = violations.iter();
    #[cfg(verus_only)]
    proof! { proof::lemma_visits_set(listed.remaining(), violations@); }

    let mut findings = Vec::new();
    #[cfg_attr(verus_only, verus_spec(iter => invariant
        proof::is_finished(reach),
        nodes@[root.entry.at()].owner == Owner::Local,
        proof::is_caller_list(nodes@, callers@), proof::cache_ok(nodes@, cache@),
        reach.nodes@ == nodes@,
        reach.visits@[0].node == root.entry.at(),
        proof::is_exact(nodes@, root.entry.at(), inferred),
        proof::visits_set(iter.seq(), violations@),
        iter.seq().no_duplicates(),
        forall|v: Violation| #[trigger] violations@.contains(v)
            <==> is_violation(root.contract, inferred, v),
        findings@.len() == iter.index(),
        forall|v: Violation| #[trigger] proof::comes_before(iter.seq(), iter.index() as int, v)
            ==> is_found(findings@, v),
        forall|i: int| 0 <= i < findings@.len() ==> {
            &&& (#[trigger] findings@[i]).about() == *iter.seq()[i]
            &&& proof::is_evidence(
                nodes@, root.entry.at(), proof::fact_of(findings@[i].about()), findings@[i].proof())
        },
    ))]
    for violation in listed {
        #[cfg(verus_only)]
        proof_decl! {
            assert(violations@.contains(*violation));
            proof::lemma_comes_next(iter.seq(), iter.index() as int);
            let ghost before = findings@;
        }
        findings.push(reach.finding(*violation, callers, cache));
        #[cfg(verus_only)]
        proof! { lemma_found_longer(before, findings@); }
    }
    let exhaustion = reach.look_up(Fact::MayExhaust, callers, cache);
    let limits = LimitPlaces {
        requests: if root.contract.allocation.judged_requests().is_some() {
            reach.look_up(Fact::MayAllocate, callers, cache)
        } else {
            None
        },
        copies: if root.contract.copies.is_some() {
            reach.look_up(Fact::MayCopy, callers, cache)
        } else {
            None
        },
        budgets: if root.contract.steps {
            reach.look_up(Fact::NewBudget, callers, cache)
        } else {
            None
        },
    };
    #[cfg(verus_only)]
    proof! {
        assert forall|v: Violation| #[trigger] is_violation(root.contract, inferred, v) implies
            is_found(findings@, v) by {
            assert(violations@.contains(v));
        }
    }

    let report = RootReport::new(
        root.path.clone(),
        root.contract.clone(),
        inferred,
        reach.rule_hits(),
        findings,
        exhaustion,
        limits,
    )
    .expect("there is one finding for each violation of the same facts");
    #[cfg(verus_only)]
    proof! { proof::lemma_judged(nodes@, *root, report); }

    report
}

/// The first step on a shortest path entirely outside the checked crate
#[derive(Clone, Copy)]
#[cfg_attr(verus_only, verus_verify)]
struct Hop {
    distance: usize,
    next: Option<usize>,
}

/// One reverse search per distinct diagnostic fact, shared across contracts
#[cfg_attr(verus_only, verus_verify)]
struct Routes {
    fact: Fact,
    hops: Vec<Option<Hop>>,
    // avoid a random read of the graph for each visit of each contract
    owners: Vec<Owner>,
}

#[cfg_attr(verus_only, verus_verify)]
impl Routes {
    #[cfg_attr(verus_only, verus_spec(index =>
        requires proof::is_closed(nodes@), proof::is_caller_list(nodes@, callers@),
            proof::cache_ok(nodes@, old(cache)@),
        ensures proof::cache_ok(nodes@, final(cache)@),
            index < final(cache)@.len(), final(cache)@[index as int].fact == fact,))]
    fn index(nodes: &[Node], callers: &[Vec<usize>], cache: &mut Vec<Self>, fact: Fact) -> usize {
        #[cfg_attr(verus_only, verus_spec(iter => invariant
            cache@ == old(cache)@, proof::cache_ok(nodes@, cache@),
        ))]
        for (index, routes) in cache.iter().enumerate() {
            if routes.fact == fact {
                return index;
            }
        }
        let index = cache.len();
        cache.push(Self::build(nodes, callers, fact));
        index
    }

    #[cfg_attr(verus_only, verus_spec(routes =>
        requires proof::is_closed(nodes@), proof::is_caller_list(nodes@, callers@),
        ensures routes.fact == fact, proof::routed(nodes@, routes),))]
    fn build(nodes: &[Node], callers: &[Vec<usize>], fact: Fact) -> Self {
        #[cfg(verus_only)]
        proof! { assert(nodes.len() <= usize::MAX); }
        let mut owners = Vec::new();
        let mut hops = vec![None; nodes.len()];
        let mut order = Vec::new();
        #[cfg_attr(verus_only, verus_spec(iter => invariant
            proof::routing(nodes@, fact, hops@, order@, 0),
            owners@.len() == iter.index(),
            forall|i: int| 0 <= i < owners@.len() ==> (#[trigger] owners@[i]) == nodes@[i].owner,
            forall|n: int| 0 <= n < iter.index() && nodes@[n].owner != Owner::Local
                && proof::establishes(nodes@[n], fact) ==> (#[trigger] hops@[n]) is Some,
            forall|n: int| iter.index() <= n < nodes@.len() ==> (#[trigger] hops@[n]) is None,
        ))]
        for (n, node) in nodes.iter().enumerate() {
            owners.push(node.owner);
            if node.owner != Owner::Local && node.source(fact).is_some() {
                #[cfg(verus_only)]
                proof_decl! { let ghost old_hops = hops@; let ghost old_order = order@; }
                hops[n] = Some(Hop {
                    distance: 0,
                    next: None,
                });
                order.push(n);
                #[cfg(verus_only)]
                proof! { proof::lemma_route_added(nodes@, fact, old_hops, hops@, old_order, order@, 0, n); }
            }
        }

        let mut position = 0;
        #[cfg_attr(verus_only, verus_spec(
            invariant
                proof::is_caller_list(nodes@, callers@),
                proof::routing(nodes@, fact, hops@, order@, position as int),
                proof::seeded(nodes@, fact, hops@),
            ensures position == order@.len(),
            decreases nodes@.len() - position,
        ))]
        while let Some(&callee) = order.get(position) {
            #[cfg(verus_only)]
            proof! { proof::lemma_order_bound(nodes@, fact, hops@, order@, position as int); assert(order@[position as int] == callee); assert(hops@[callee as int]->Some_0.distance <= position); }
            let distance = hops[callee].expect("queued nodes have a route").distance + 1;
            #[cfg_attr(verus_only, verus_spec(iter => invariant
                proof::is_caller_list(nodes@, callers@),
                proof::routing(nodes@, fact, hops@, order@, position as int),
                proof::seeded(nodes@, fact, hops@),
                position < order@.len(), order@[position as int] == callee,
                callee < nodes@.len(),
                distance == hops@[callee as int]->Some_0.distance + 1,
                proof::iterates(iter.seq(), callers@[callee as int]@),
                forall|k: int| 0 <= k < iter.index() ==> {
                    let n = (#[trigger] callers@[callee as int]@[k]) as int;
                    nodes@[n].owner != Owner::Local ==> hops@[n] is Some
                },
            ))]
            for &caller in &callers[callee] {
                #[cfg(verus_only)]
                proof! { assert(callers@[callee as int]@[iter.index() as int] == caller); }
                if nodes[caller].owner != Owner::Local && hops[caller].is_none() {
                    #[cfg(verus_only)]
                    proof_decl! { let ghost old_hops = hops@; let ghost old_order = order@; }
                    hops[caller] = Some(Hop {
                        distance,
                        next: Some(callee),
                    });
                    order.push(caller);
                    #[cfg(verus_only)]
                    proof! { proof::lemma_route_added(nodes@, fact, old_hops, hops@, old_order, order@, position as int, caller); }
                }
            }
            #[cfg(verus_only)]
            proof! { proof::lemma_routed_callers(nodes@, fact, hops@, order@, position as int, callers@); }
            position += 1;
        }
        #[cfg(verus_only)]
        proof! { proof::lemma_routes_complete(nodes@, fact, hops@, order@); }
        Self { fact, hops, owners }
    }
}

/// A fact in local code or the last call out of it
#[cfg_attr(verus_only, verus_verify)]
enum Action<'a> {
    Operation(Source<'a>),
    Call(&'a Edge),
}

#[cfg_attr(verus_only, verus_verify)]
struct Choice<'a> {
    #[cfg(verus_only)]
    slot: usize,
    position: usize,
    action: Action<'a>,
    length: usize,
}

/// Only positioned operations have a driver identity
#[cfg_attr(verus_only, verus_verify)]
struct Places<'a> {
    by_id: BTreeMap<usize, usize>,
    choices: Vec<Choice<'a>>,
}

#[cfg_attr(verus_only, verus_verify)]
impl<'a> Places<'a> {
    #[cfg_attr(verus_only, verus_spec(
        requires proof::indexed(*old(self)),
        ensures proof::indexed(*final(self)),
            proof::keys(final(self).choices@) == proof::keys(old(self).choices@).insert(proof::key(choice)),
            forall|i: int| 0 <= i < final(self).choices@.len() ==>
                (#[trigger] final(self).choices@[i]) == choice || old(self).choices@.contains(final(self).choices@[i]),
    ))]
    fn add(&mut self, choice: Choice<'a>) {
        #[cfg(verus_only)]
        proof_decl! { let ghost before = self.choices@; }
        let site = match &choice.action {
            Action::Operation(source) => source.site,
            Action::Call(edge) => edge.site.as_ref(),
        };
        if let Some(site) = site {
            if let Some(&index) = self.by_id.get(&site.id.0) {
                let previous = &self.choices[index];
                if choice.length < previous.length
                    || (choice.length == previous.length
                        && matches!(previous.action, Action::Call(edge) if edge.path == EdgePath::Cleanup)
                        && matches!(choice.action, Action::Call(edge) if edge.path == EdgePath::Normal))
                {
                    self.choices[index] = choice;
                }
                #[cfg(verus_only)]
                proof! { proof::lemma_recorded(before, self.choices@, choice, index as int); }
                return;
            }
            self.by_id.insert(site.id.0, self.choices.len());
        }
        self.choices.push(choice);
        #[cfg(verus_only)]
        proof! { proof::lemma_recorded(before, self.choices@, choice, before.len() as int); }
    }
}

/// Everything one root reaches, in breadth-first order
#[cfg_attr(verus_only, verus_verify)]
struct Reach<'a> {
    nodes: &'a [Node],
    visits: Vec<Visit<'a>>,
}

/// First arrival at a node, which is on a shortest path
#[cfg_attr(verus_only, verus_verify)]
struct Visit<'a> {
    node: usize,
    depth: usize,
    /// Position of the caller in [`Reach::visits`] and the edge taken, or `None` at the entry
    arrival: Option<(usize, &'a Edge)>,
}

#[cfg_attr(verus_only, verus_verify)]
impl<'a> Reach<'a> {
    /// Visits each reachable node once, taking edges in the order the driver recorded them
    #[cfg_attr(verus_only, verus_spec(reach =>
        requires
            proof::is_closed(nodes@),
            entry.at() < nodes@.len(),
        ensures
            reach.nodes@ == nodes@,
            proof::is_finished(reach),
            reach.visits@[0].node == entry.at(),))]
    fn from_entry(nodes: &'a [Node], entry: NodeId) -> Self {
        let mut is_seen = vec![false; nodes.len()];
        is_seen[entry.0] = true;
        let mut visits = vec![Visit {
            node: entry.0,
            depth: 0,
            arrival: None,
        }];

        let mut position = 0;
        #[cfg_attr(verus_only, verus_spec(
            invariant
                proof::is_closed(nodes@),
                is_seen@.len() == nodes@.len(),
                position <= visits@.len(),
                visits@[0].node == entry.at(),
                proof::is_search(nodes@, visits@),
                proof::is_search_complete(nodes@, visits@, position as int),
                forall|n: int| 0 <= n < nodes@.len()
                    ==> #[trigger] is_seen@[n] == proof::is_visited(visits@, n),
            ensures position == visits@.len(),
            decreases nodes@.len() - position,
        ))]
        while visits.get(position).is_some() {
            #[cfg(verus_only)]
            proof_decl! {
                let ghost node = visits@[position as int].node as int;
                proof::lemma_visits_are_few(nodes@, visits@);
            }
            #[cfg_attr(verus_only, verus_spec(iter => invariant
                proof::is_closed(nodes@),
                is_seen@.len() == nodes@.len(),
                position < visits@.len(),
                visits@[0].node == entry.at(),
                visits@[position as int].node == node,
                proof::iterates(iter.seq(), proof::edges(nodes@[node])),
                0 <= node < nodes@.len(),
                proof::is_search(nodes@, visits@),
                proof::is_search_complete(nodes@, visits@, position as int),
                forall|n: int| 0 <= n < nodes@.len()
                    ==> #[trigger] is_seen@[n] == proof::is_visited(visits@, n),
                forall|k: int| 0 <= k < iter.index() ==> proof::is_visited(
                    visits@, (#[trigger] proof::edges(nodes@[node])[k]).callee.at()),
            ))]
            for edge in nodes[visits[position].node].edges() {
                #[cfg(verus_only)]
                proof_decl! {
                    let ghost before = visits@;
                    assert(proof::edges(nodes@[node])[iter.index() as int] == *edge);
                }
                if !is_seen[edge.callee.0] {
                    is_seen[edge.callee.0] = true;
                    visits.push(Visit {
                        node: edge.callee.0,
                        depth: visits[position].depth.saturating_add(1),
                        arrival: Some((position, edge)),
                    });
                    #[cfg(verus_only)]
                    proof! {
                        let visit = visits@.last();
                        assert(visit.node == edge.callee.0 && visit.arrival == Some((position, edge)));
                        proof::lemma_visit_added(nodes@, before, visit, visits@);
                    }
                }
            }
            #[cfg(verus_only)]
            proof! { proof::lemma_visit_complete(nodes@, visits@, position as int); }
            position += 1;
        }

        Self { nodes, visits }
    }

    #[cfg_attr(verus_only, verus_verify(external_body))]
    fn rule_hits(&self) -> BTreeMap<RuleId, NonZeroU64> {
        let mut hits = BTreeMap::new();
        for rule in self
            .visits
            .iter()
            .flat_map(|visit| self.nodes[visit.node].rules())
        {
            hits.entry(rule.clone())
                .and_modify(|count: &mut NonZeroU64| *count = count.saturating_add(1))
                .or_insert(NonZeroU64::MIN);
        }

        hits
    }

    #[cfg_attr(verus_only, verus_spec(finding =>
        requires
            proof::is_finished(*self),
            proof::can(self.nodes@, self.visits@[0].node as int, proof::fact_of(violation)),
            self.nodes@[self.visits@[0].node as int].owner == Owner::Local,
            proof::is_caller_list(self.nodes@, callers@), proof::cache_ok(self.nodes@, old(cache)@),
        ensures
            proof::cache_ok(self.nodes@, final(cache)@),
            finding.about() == violation,
            proof::is_evidence(
                self.nodes@, self.visits@[0].node as int, proof::fact_of(violation), finding.proof()),))]
    fn finding(
        &self,
        violation: Violation,
        callers: &[Vec<usize>],
        cache: &mut Vec<Routes>,
    ) -> Finding {
        let fact = match violation {
            Violation::ForbiddenService { service } => Fact::Service(service),
            Violation::PotentialAllocation {} => Fact::MayAllocate,
            Violation::PotentialWait {} => Fact::MayWait,
            Violation::PotentialVariation {} => Fact::MayVary,
            Violation::Unknown { unknown } => Fact::Unknown(unknown),
        };
        let evidence = self
            .look_up(fact, callers, cache)
            .expect("a propagated fact has a reachable source");

        Finding::new(violation, evidence)
    }

    /// Finds every place for a fact, or nothing when the root cannot reach it
    #[cfg_attr(verus_only, verus_spec(found =>
        requires
            proof::is_finished(*self),
            self.nodes@[self.visits@[0].node as int].owner == Owner::Local,
            proof::is_caller_list(self.nodes@, callers@), proof::cache_ok(self.nodes@, old(cache)@),
        ensures
            proof::cache_ok(self.nodes@, final(cache)@),
            proof::is_answer(self.nodes@, self.visits@[0].node as int, fact, found),))]
    fn look_up(
        &self,
        fact: Fact,
        callers: &[Vec<usize>],
        cache: &mut Vec<Routes>,
    ) -> Option<Evidence> {
        let index = Routes::index(self.nodes, callers, cache, fact);
        self.evidence(&cache[index])
    }

    /// Counts each place once even when reached through different concrete instances
    #[cfg_attr(verus_only, verus_spec(found =>
        requires proof::is_finished(*self), self.nodes@[self.visits@[0].node as int].owner == Owner::Local,
            proof::routed(self.nodes@, *routes),
        ensures match found {
            Some(evidence) => proof::is_evidence(
                self.nodes@, self.visits@[0].node as int, routes.fact, evidence),
            None => !proof::can(self.nodes@, self.visits@[0].node as int, routes.fact),
        },))]
    fn evidence(&self, routes: &Routes) -> Option<Evidence> {
        let choices = self.places(routes);
        let count = NonZeroU64::new(choices.len() as u64)?;
        let mut witnesses = Vec::new();
        #[cfg_attr(verus_only, verus_spec(invariant
            proof::is_finished(*self),
            proof::routed(self.nodes@, *routes),
            proof::all_real(*self, *routes, choices@),
            witnesses@.len() <= choices@.len(),
            forall|i: int| 0 <= i < witnesses@.len() ==> {
                let w = #[trigger] witnesses@[i];
                &&& w.place <= w.steps@.len()
                &&& proof::shows(self.nodes@, choices@[i], w)
                &&& proof::is_real(self.nodes@, self.visits@[0].node as int, routes.fact, w)
            },
            decreases choices@.len() - witnesses@.len(),
        ))]
        while witnesses.len() < choices.len() {
            witnesses.push(self.witness(&choices[witnesses.len()], routes));
        }
        let evidence = Evidence::new(count, witnesses).expect("one path per place");
        #[cfg(verus_only)]
        proof! {
            let entry = self.visits@[0].node as int;
            proof::lemma_collected(self.nodes@, entry, routes.fact, evidence, *self, *routes, choices@);
        }
        Some(evidence)
    }

    #[cfg_attr(verus_only, verus_spec(choices =>
        requires proof::is_finished(*self), self.nodes@[self.visits@[0].node as int].owner == Owner::Local,
            proof::routed(self.nodes@, *routes),
        ensures proof::all_real(*self, *routes, choices@),
            proof::accounts_for(*self, *routes, choices@, self.visits@.len() as int),
            choices@.len() == 0 ==> !proof::can(self.nodes@, self.visits@[0].node as int, routes.fact),
    ))]
    fn places(&self, routes: &Routes) -> Vec<Choice<'a>> {
        #[cfg(verus_only)]
        proof! { proof::lemma_done(*self); }
        let mut places = Places {
            by_id: BTreeMap::new(),
            choices: Vec::new(),
        };
        #[cfg(verus_only)]
        proof! { proof::lemma_nothing_scanned(*self, *routes, places.choices@); }
        #[cfg_attr(verus_only, verus_spec(outer => invariant
            proof::is_done(*self),
            routes.hops@.len() == self.nodes@.len(),
            routes.owners@.len() == self.nodes@.len(),
            forall|i: int| 0 <= i < self.nodes@.len()
                ==> (#[trigger] routes.owners@[i]) == self.nodes@[i].owner,
            proof::indexed(places), proof::all_real(*self, *routes, places.choices@),
            proof::accounts_for(*self, *routes, places.choices@, outer.index() as int),
        ))]
        for (position, visit) in self.visits.iter().enumerate() {
            #[cfg(verus_only)]
            proof! {
                proof::lemma_visit_inside(*self, position as int);
                assert(routes.owners@[visit.node as int] == self.nodes@[visit.node as int].owner);
            }
            if routes.owners[visit.node] == Owner::Local {
                let node = &self.nodes[visit.node];
                #[cfg(verus_only)]
                proof! { proof::lemma_done(*self); }
                let sources = node.sources();
                let mut slot = 0;
                #[cfg_attr(verus_only, verus_spec(invariant
                    slot <= sources@.len(),
                    position < self.visits@.len(), self.visits@[position as int] == *visit,
                    visit.node < self.nodes@.len(),
                    *node == self.nodes@[visit.node as int], node.owner == Owner::Local,
                    proof::indexed(places), proof::all_real(*self, *routes, places.choices@),
                    proof::accounts_for(*self, *routes, places.choices@, position as int),
                    forall|i: int| 0 <= i < sources@.len() ==> proof::describes(*node, i, #[trigger] sources@[i]),
                    forall|i: int| 0 <= i < sources@.len() ==> proof::is_source(*node, #[trigger] sources@[i]),
                    forall|i: int| 0 <= i < slot && (#[trigger] sources@[i]).fact == routes.fact
                        ==> proof::keys(places.choices@).contains(proof::operation_key(position as int, i, sources@[i].site)),
                    decreases sources@.len() - slot,
                ))]
                while slot < sources.len() {
                    let source = sources[slot];
                    if source.fact == routes.fact {
                        #[cfg(verus_only)]
                        proof_decl! { let ghost before = places.choices@; }
                        let choice = Choice {
                            #[cfg(verus_only)]
                            slot,
                            position,
                            action: Action::Operation(source),
                            length: visit.depth,
                        };
                        places.add(choice);
                        #[cfg(verus_only)]
                        proof! {
                            proof::lemma_preserves(*self, *routes, before, places.choices@, choice, position as int);
                        }
                    }
                    slot += 1;
                }
                #[cfg(verus_only)]
                proof! { proof::lemma_sources_covered(*self, *routes, places.choices@, position as int, sources@); }
                #[cfg_attr(verus_only, verus_spec(inner => invariant
                    position < self.visits@.len(), self.visits@[position as int] == *visit,
                    visit.node < self.nodes@.len(),
                    *node == self.nodes@[visit.node as int], node.owner == Owner::Local,
                    proof::indexed(places), proof::all_real(*self, *routes, places.choices@),
                    proof::accounts_for(*self, *routes, places.choices@, position as int),
                    proof::operations_covered(*node, position as int, routes.fact, proof::keys(places.choices@)),
                    proof::is_closed(self.nodes@), routes.hops@.len() == self.nodes@.len(),
                    proof::calls_covered(*node, position as int, *routes, proof::keys(places.choices@), inner.index() as int),
                ))]
                for slot in 0..node.edges().len() {
                    let edge = &node.edges()[slot];
                    if let Some(hop) = routes.hops[edge.callee.0] {
                        #[cfg(verus_only)]
                        proof_decl! { let ghost before = places.choices@; }
                        let choice = Choice {
                            #[cfg(verus_only)]
                            slot,
                            position,
                            action: Action::Call(edge),
                            length: visit.depth.saturating_add(1).saturating_add(hop.distance),
                        };
                        places.add(choice);
                        #[cfg(verus_only)]
                        proof! {
                            proof::lemma_preserves(*self, *routes, before, places.choices@, choice, position as int);
                            proof::lemma_keep_operations(*node, position as int, routes.fact, proof::keys(before), proof::keys(places.choices@));
                        }
                    }
                }
            }
            #[cfg(verus_only)]
            proof! { proof::lemma_visit_scanned(*self, *routes, places.choices@, position as int); }
        }
        #[cfg(verus_only)]
        proof! { proof::lemma_no_places(*self, *routes, places.choices@); }
        places.choices
    }

    #[cfg_attr(verus_only, verus_spec(witness =>
        requires proof::is_finished(*self), proof::routed(self.nodes@, *routes),
            proof::real_choice(*self, *routes, *choice),
        ensures proof::is_real(self.nodes@, self.visits@[0].node as int, routes.fact, witness),
            proof::shows(self.nodes@, *choice, witness), witness.place <= witness.steps@.len(),))]
    fn witness(&self, choice: &Choice<'_>, routes: &Routes) -> Witness {
        let position = choice.position;
        let mut steps = Vec::new();
        let mut visit = &self.visits[position];
        #[cfg(verus_only)]
        proof_decl! {
            proof::lemma_done(*self);
            let ghost mut at = position as int;
            let ghost mut path = seq![visit.node as int];
        }
        #[cfg_attr(verus_only, verus_spec(
            invariant
                proof::is_finished(*self),
                0 <= at < self.visits@.len(),
                *visit == self.visits@[at],
                path[0] == visit.node,
                path.last() == self.visits@[position as int].node,
                proof::is_backwards(self.nodes@, path, steps@),
            ensures
                visit.arrival is None,
            decreases at,
        ))]
        while let Some((caller, edge)) = visit.arrival {
            #[cfg(verus_only)]
            proof_decl! {
                let ghost before = steps@;
                assert(proof::is_arrival(self.nodes@, self.visits@, self.visits@[at], at));
            }
            steps.push(WitnessStep {
                callee: self.nodes[visit.node].label.clone(),
                owner: self.nodes[visit.node].owner,
                kind: edge.kind,
                path: edge.path,
                site: location(edge.site.as_ref()),
            });
            visit = &self.visits[caller];
            #[cfg(verus_only)]
            proof! {
                let longer = seq![visit.node as int] + path;
                proof::lemma_step_added(self.nodes@, path, before, visit.node as int, steps@.last(), steps@);
                path = longer;
                at = caller as int;
            }
        }
        #[cfg(verus_only)]
        proof_decl! { let ghost backwards = steps@; }
        steps.reverse();
        #[cfg(verus_only)]
        proof! {
            assert(at > 0 ==> proof::is_arrival(self.nodes@, self.visits@, self.visits@[at], at));
            assert(at == 0);
            proof::lemma_reversed(self.nodes@, path, backwards, steps@);
            assert(proof::follows(self.nodes@, path, self.visits@[0].node as int, path.last(), steps@));
        }

        let place = steps.len();
        let source = match &choice.action {
            Action::Operation(source) => *source,
            Action::Call(first) => {
                let mut edge = *first;
                #[cfg_attr(verus_only, verus_spec(
                    invariant
                        proof::routed(self.nodes@, *routes),
                        proof::follows(self.nodes@, path, self.visits@[0].node as int, path.last(), steps@),
                        0 <= path.last() < self.nodes@.len(),
                        proof::edges(self.nodes@[path.last()]).contains(*edge),
                        edge.callee.at() < self.nodes@.len(),
                        routes.hops@[edge.callee.at()] is Some,
                        place < path.len(),
                        place == steps@.len() ==> edge == *first,
                        place < steps@.len() ==> proof::marks_call(self.nodes@, steps@[place as int], **first),
                        self.nodes@[path[place as int]].owner == Owner::Local,
                        forall|i: int| place < i < path.len() ==> self.nodes@[#[trigger] path[i]].owner != Owner::Local,
                    decreases routes.hops@[edge.callee.at()]->Some_0.distance,
                ))]
                #[cfg_attr(verus_only, verifier::loop_isolation(false))]
                loop {
                    #[cfg(verus_only)]
                    proof_decl! { let ghost before = steps@; }
                    let current = edge.callee.0;
                    steps.push(WitnessStep {
                        callee: self.nodes[current].label.clone(),
                        owner: self.nodes[current].owner,
                        kind: edge.kind,
                        path: edge.path,
                        site: location(edge.site.as_ref()),
                    });
                    #[cfg(verus_only)]
                    proof! {
                        proof::lemma_forward(self.nodes@, path, before, self.visits@[0].node as int,
                            *edge, steps@);
                        path = path.push(current as int);
                    }
                    let hop = routes.hops[current].expect("every step has an external route");
                    let Some(next) = hop.next else {
                        break self.nodes[current]
                            .source(routes.fact)
                            .expect("the last node has the fact");
                    };
                    edge = self.nodes[current].edge_to(next);
                }
            }
        };
        let witness = Witness {
            place,
            steps,
            operation: source.operation.clone(),
            rule: source.rule.cloned(),
            site: location(source.site),
        };
        #[cfg(verus_only)]
        proof! {
            assert(proof::follows(
                self.nodes@, path, self.visits@[0].node as int, path.last(), witness.steps@));
            assert(proof::through_place(self.nodes@, path, witness.place as int));
        }
        witness
    }
}

#[cfg(test)]
mod tests {
    use crate::policy::{AllocationPolicy, Contract, ServiceSet};

    use super::{
        Edge, EdgeKind, EdgePath, GraphBuilder, GraphError, NodeBody, NodeId, Owner, Root,
    };

    fn calls(callee: NodeId) -> NodeBody {
        NodeBody::Analyzed {
            observations: Vec::new(),
            edges: vec![Edge {
                callee,
                kind: EdgeKind::Call,
                path: EdgePath::Normal,
                site: None,
            }],
        }
    }

    fn root(entry: NodeId) -> Root {
        Root {
            path: "crate::draw".parse().unwrap(),
            contract: Contract {
                conditions: Default::default(),
                copies: None,
                steps: false,
                no_block: false,
                deterministic: false,
                stack: None,
                no_panic: None,
                effects: ServiceSet::EMPTY,
                allocation: AllocationPolicy::GuardedNone,
            },
            entry,
        }
    }

    #[test]
    fn summaries_need_no_contract() {
        let mut builder = GraphBuilder::new();
        let first = builder.intern("entry", Owner::Local);
        let second = builder.intern("helper", Owner::Local);
        builder.describe(first, calls(second)).unwrap();
        let missing = super::UNREVIEWED_WAIT;
        builder
            .describe(
                second,
                NodeBody::Opaque {
                    known: vec![],
                    missing,
                },
            )
            .unwrap();
        let graph = builder.finish().unwrap();
        let facts = super::summaries(&graph);
        assert_eq!(facts.len(), 2);
        assert_eq!(facts[0].unknowns, [missing].into());
        assert_eq!(facts[1], facts[0]);
        assert_eq!(
            graph.nodes()[1].sources()[0].fact,
            super::Fact::Unknown(missing)
        );
    }

    #[test]
    fn a_cycle_with_repeated_labels_builds() {
        let mut builder = GraphBuilder::new();
        let first = builder.intern("sample", Owner::Local);
        let second = builder.intern("sample", Owner::Local);
        builder.describe(first, calls(second)).unwrap();
        builder.describe(second, calls(first)).unwrap();
        builder.add_root(root(first));

        let graph = builder.finish().unwrap();
        assert_eq!(graph.nodes().len(), 2);
        assert_eq!(graph.roots()[0].entry, first);
    }

    #[test]
    fn incomplete_graphs_are_rejected() {
        let mut undescribed = GraphBuilder::new();
        undescribed.intern("shade", Owner::Local);
        assert_eq!(
            undescribed.finish(),
            Err(GraphError::Undescribed("shade".to_owned()))
        );

        let mut foreign = GraphBuilder::new();
        let node = foreign.intern("draw", Owner::Local);
        foreign.describe(node, calls(NodeId(7))).unwrap();
        assert_eq!(
            foreign.describe(node, calls(node)),
            Err(GraphError::DescribedTwice("draw".to_owned()))
        );
        assert_eq!(foreign.finish(), Err(GraphError::ForeignNode(7)));

        let mut repeated = GraphBuilder::new();
        let node = repeated.intern("draw", Owner::Local);
        repeated.describe(node, calls(node)).unwrap();
        repeated.add_root(root(node));
        repeated.add_root(root(node));
        assert_eq!(
            repeated.finish(),
            Err(GraphError::DuplicateRoot("crate::draw".parse().unwrap()))
        );
    }
}
