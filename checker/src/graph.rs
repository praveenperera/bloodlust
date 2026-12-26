//! Owned call graph handed from the compiler driver to the analysis
//!
//! The driver interns one node per resolved function instance, then describes it exactly once. A
//! node without a description cannot reach the analysis

use std::{collections::BTreeSet, num::NonZeroU32};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    policy::{Contract, RootPath, RuleId, Service, ServiceSet},
    report::{DiagnosticCode, RootReport},
};

/// Largest number of instances the driver expands in one run
pub const MAX_INSTANCES: usize = 50_000;

/// Largest number of edges the driver records in one run
pub const MAX_EDGES: usize = 250_000;

/// Position in a source file, counted from one
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceLocation {
    /// File as named by the compiler
    pub file: String,
    /// Line number
    pub line: NonZeroU32,
    /// Column number
    pub column: NonZeroU32,
}

/// Dimension that a missing fact can affect
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UnknownDimension {
    /// Only services
    Effects,
    /// Only allocation
    Allocation,
    /// Services and allocation
    Both,
}

/// Why a fact could not be established
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UnknownReason {
    /// Call through a function pointer
    FunctionPointer,
    /// Call through a trait object
    DynamicDispatch,
    /// Foreign function without a rule
    RawFfi,
    /// Dependency body that is neither available nor covered by a rule
    OpaqueDependency,
    /// Type parameter left unresolved at the call
    UnresolvedGeneric,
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

impl UnknownReason {
    /// Returns whether the fact is unresolved (`BL201`) or the form is unsupported (`BL202`)
    pub const fn code(self) -> DiagnosticCode {
        match self {
            Self::FunctionPointer
            | Self::DynamicDispatch
            | Self::RawFfi
            | Self::OpaqueDependency
            | Self::UnresolvedGeneric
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
pub struct Unknown {
    /// Why the fact is missing
    pub reason: UnknownReason,
    /// Dimension it can affect
    pub dimension: UnknownDimension,
}

/// Fact established at one place in a body
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fact {
    /// The operation can use a service
    Service(Service),
    /// The operation can request heap storage
    MayAllocate,
    /// The operation can do something that was not established
    Unknown(Unknown),
}

/// Fact together with its evidence
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    /// What was established
    pub fact: Fact,
    /// Rule that classified the operation, when one did
    pub rule: Option<RuleId>,
    /// Operation as shown to a user, such as `std::time::Instant::now`
    pub operation: String,
    /// Where it happens, or `None` in generated code without a source position
    pub site: Option<SourceLocation>,
}

/// How control passes to a callee
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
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
pub struct Edge {
    /// Called instance
    pub callee: NodeId,
    /// How control passes to it
    pub kind: EdgeKind,
    /// Ordinary or cleanup path
    pub path: EdgePath,
    /// Call site, or `None` in generated code without a source position
    pub site: Option<SourceLocation>,
}

/// Facts of a reviewed operation, complete for both dimensions
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewedLeaf {
    /// Rule that holds the review
    pub rule: RuleId,
    /// Every service the operation can use
    pub services: ServiceSet,
    /// Whether the operation can request heap storage
    pub may_allocate: bool,
}

/// How the behavior of an instance is known
#[derive(Debug, Clone, PartialEq, Eq)]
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
pub struct NodeId(usize);

impl NodeId {
    /// Returns the position of the node in [`Graph::nodes`]
    pub const fn index(self) -> usize {
        self.0
    }
}

/// Instance with a complete description
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// Name for people only, which can repeat across instances
    pub label: String,
    /// How its behavior is known
    pub body: NodeBody,
}

/// Contract function where a check starts
#[derive(Debug, Clone, PartialEq, Eq)]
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
}

/// Graph that breaks the agreement between the driver and the analysis
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum GraphError {
    /// A node was interned but never described
    #[error("instance `{0}` was never described")]
    Undescribed(String),
    /// A node was described twice
    #[error("instance `{0}` was described more than once")]
    DescribedTwice(String),
    /// A handle belongs to another builder
    #[error("node {0} does not belong to this graph")]
    ForeignNode(usize),
    /// Two contract functions share a path
    #[error("root `{0}` was discovered more than once")]
    DuplicateRoot(RootPath),
}

/// Collects a graph while the driver walks compiler bodies
///
/// Intern an instance before walking it so that a recursive call finds the existing node
#[derive(Debug, Default)]
pub struct GraphBuilder {
    nodes: Vec<(String, Option<NodeBody>)>,
    roots: Vec<Root>,
}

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
    pub fn intern(&mut self, label: impl Into<String>) -> NodeId {
        let id = NodeId(self.nodes.len());
        self.nodes.push((label.into(), None));

        id
    }

    /// Describes an interned instance
    ///
    /// # Errors
    ///
    /// Fails when the node is foreign or already described
    pub fn describe(&mut self, node: NodeId, body: NodeBody) -> Result<(), GraphError> {
        let (label, slot) = self
            .nodes
            .get_mut(node.0)
            .ok_or(GraphError::ForeignNode(node.0))?;
        if slot.is_some() {
            return Err(GraphError::DescribedTwice(label.clone()));
        }
        *slot = Some(body);

        Ok(())
    }

    /// Adds a contract function
    pub fn add_root(&mut self, root: Root) {
        self.roots.push(root);
    }

    /// Checks the whole graph
    ///
    /// # Errors
    ///
    /// Fails on an undescribed node, a foreign handle or a repeated root path
    pub fn finish(self) -> Result<Graph, GraphError> {
        let nodes = self
            .nodes
            .into_iter()
            .map(|(label, body)| match body {
                Some(body) => Ok(Node { label, body }),
                None => Err(GraphError::Undescribed(label)),
            })
            .collect::<Result<Vec<_>, _>>()?;

        let callees = nodes.iter().flat_map(|node| match &node.body {
            NodeBody::Analyzed { edges, .. } => edges.as_slice(),
            NodeBody::Reviewed(_) | NodeBody::Opaque { .. } => &[],
        });
        let handles = callees
            .map(|edge| edge.callee)
            .chain(self.roots.iter().map(|root| root.entry));
        for NodeId(index) in handles {
            if index >= nodes.len() {
                return Err(GraphError::ForeignNode(index));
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

/// Propagates facts to every root and judges each one against its contract
///
/// Reports follow the order of [`Graph::roots`]
///
/// # M0 placeholder
///
/// Always panics, so a missing analysis can never look like a pass
pub fn analyze(_graph: &Graph) -> Vec<RootReport> {
    unimplemented!("graph analysis is not part of the M0 baseline")
}

#[cfg(test)]
mod tests {
    use crate::policy::{AllocationPolicy, Contract, ServiceSet};

    use super::{Edge, EdgeKind, EdgePath, GraphBuilder, GraphError, NodeBody, NodeId, Root};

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
                effects: ServiceSet::EMPTY,
                allocation: AllocationPolicy::None,
            },
            entry,
        }
    }

    #[test]
    fn a_cycle_with_repeated_labels_builds() {
        let mut builder = GraphBuilder::new();
        let first = builder.intern("sample");
        let second = builder.intern("sample");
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
        undescribed.intern("shade");
        assert_eq!(
            undescribed.finish(),
            Err(GraphError::Undescribed("shade".to_owned()))
        );

        let mut foreign = GraphBuilder::new();
        let node = foreign.intern("draw");
        foreign.describe(node, calls(NodeId(7))).unwrap();
        assert_eq!(
            foreign.describe(node, calls(node)),
            Err(GraphError::DescribedTwice("draw".to_owned()))
        );
        assert_eq!(foreign.finish(), Err(GraphError::ForeignNode(7)));

        let mut repeated = GraphBuilder::new();
        let node = repeated.intern("draw");
        repeated.describe(node, calls(node)).unwrap();
        repeated.add_root(root(node));
        repeated.add_root(root(node));
        assert_eq!(
            repeated.finish(),
            Err(GraphError::DuplicateRoot("crate::draw".parse().unwrap()))
        );
    }
}
