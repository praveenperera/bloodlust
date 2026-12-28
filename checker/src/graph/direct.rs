//! Prefer a normal route for the same finding at the same compiler place

use std::collections::{BTreeMap, HashSet};

use super::{
    Action, Choice, EdgePath, Fact, Graph, Node, NodeBody, NodeId, PlaceId, Reach, Routes, analyze,
    callers,
};
use crate::report::RootReport;

/// Judges the full graph, then looks for explanations without cleanup or paths through cold bodies
///
/// A shorter exceptional route stays in the report when no normal route explains that place
pub fn explain(graph: &Graph, cold: &HashSet<NodeId>) -> Vec<RootReport> {
    let mut reports = analyze(graph);
    // a reviewed leaf is the operation itself, not a path through its body
    let normal = |edge: &super::Edge| {
        edge.path == EdgePath::Normal
            && (!cold.contains(&edge.callee)
                || matches!(graph.nodes[edge.callee.index()].body, NodeBody::Reviewed(_)))
    };
    if graph.nodes.iter().flat_map(Node::edges).all(normal) {
        return reports;
    }
    // only the search for a second explanation sees a subset of the edges
    let mut ordinary = graph.nodes.clone();
    for node in &mut ordinary {
        if let NodeBody::Analyzed { edges, .. } = &mut node.body {
            edges.retain(normal);
        }
    }
    let mut all = Search::new(&graph.nodes);
    let mut direct = Search::new(&ordinary);
    for (root, report) in graph.roots.iter().zip(&mut reports) {
        let mut visits = None;
        report.revise_paths(|fact, witnesses| {
            let (full, preferred) = visits.get_or_insert_with(|| {
                (
                    Reach::from_entry(&graph.nodes, root.entry),
                    Reach::from_entry(&ordinary, root.entry),
                )
            });
            let routes = direct.routes(fact);
            let mut alternatives: BTreeMap<_, _> = preferred
                .places(routes)
                .into_iter()
                .filter_map(|choice| Some((place(&choice)?, choice)))
                .collect();
            if alternatives.is_empty() {
                return;
            }
            // the full search emits one witness per choice in this order, before source sorting
            let choices = full.places(all.routes(fact));
            assert_eq!(choices.len(), witnesses.len());
            for (choice, witness) in choices.iter().zip(witnesses) {
                if let Some(id) = place(choice)
                    && let Some(other) = alternatives.remove(&id)
                {
                    *witness = preferred.witness(&other, routes);
                }
            }
        });
    }
    reports
}

fn place(choice: &Choice<'_>) -> Option<PlaceId> {
    match &choice.action {
        Action::Operation(source) => source.site,
        Action::Call(edge) => edge.site.as_ref(),
    }
    .map(|site| site.id)
}

struct Search<'a> {
    nodes: &'a [Node],
    callers: Vec<Vec<usize>>,
    cache: Vec<Routes>,
}

impl<'a> Search<'a> {
    fn new(nodes: &'a [Node]) -> Self {
        Self {
            nodes,
            callers: callers(nodes),
            cache: Vec::new(),
        }
    }

    fn routes(&mut self, fact: Fact) -> &Routes {
        let index = Routes::index(self.nodes, &self.callers, &mut self.cache, fact);
        &self.cache[index]
    }
}
