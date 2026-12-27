//! Exhaust small directed graphs and replay the local hypotheses of the Lean theorems

use std::{
    io::{BufWriter, Write},
    process::{Command, Stdio},
};

use super::{
    Block, BlockId, Body, Bound, Edge, End, Event, Exit, Fact, Flow, Metric, Program, ReturnBudget,
    Steps, analyze, count,
    flow::block,
    scc::{Components, Link},
};
use crate::graph::{GraphBuilder, NodeBody, NodeId, Owner, UnknownReason};

const CUTOFF: u128 = 1 << 64;

fn number(value: &Bound) -> u128 {
    match value {
        Bound::Finite(n) => u128::from(*n),
        _ => CUTOFF,
    }
}

fn replay(flow: &Flow<'_>, out: &mut impl Write) {
    let program = flow.program;
    let analysis = analyze(program);
    let mut free = vec![vec![]; program.blocks.len()];
    for (i, links) in free.iter_mut().enumerate() {
        for path in &flow.paths[Exit::Prefix.at(i)] {
            if !path.charged
                && let Some(v) = path.next.or(path.call)
            {
                links.push(Link {
                    to: block(v),
                    descend: path.next.is_none(),
                });
            }
        }
    }
    let rank = Components::new(&free).group;
    for (i, links) in free.iter().enumerate() {
        let from = program.blocks[i].0;
        let regions = analysis.unticked(from.function);
        for edge in links {
            let to = program.blocks[edge.to].0;
            let reported = regions
                .iter()
                .flat_map(|r| &r.transfers)
                .any(|t| t.from == from && t.to == to && t.descend == edge.descend);
            writeln!(
                out,
                "2 {} {} {}",
                rank[i],
                rank[edge.to],
                u8::from(reported)
            )
            .unwrap();
        }
    }

    for metric in [Metric::Allocation, Metric::Copy, Metric::Relocation] {
        let solution = count::solve(flow, metric);
        for (var, paths) in flow.paths.iter().enumerate() {
            let local = program.blocks[block(var)].1.as_ref().map_or(CUTOFF, |b| {
                b.events
                    .iter()
                    .filter(|&&event| event == Event::Count(metric))
                    .count() as u128
            });
            for path in paths {
                let parent = number(solution.at(var));
                let left = path.call.map_or(0, |v| number(solution.at(v)));
                let cap = path.call.map_or(CUTOFF, |v| {
                    let owner = program.blocks[block(v)].0.function;
                    if metric == Metric::Allocation
                        && v == Exit::Return.at(block(v))
                        && let Some(guard) = program.budgets[owner.index()]
                    {
                        return u128::from(guard.limit);
                    }
                    CUTOFF
                });
                let right = path.next.map_or(0, |v| number(solution.at(v)));
                writeln!(out, "0 {parent} {local} {left} {right} {cap}").unwrap();
                let missing = |v| u8::from(matches!(solution.at(v), Bound::Unknown(_)));
                let site = flow.unknown(block(var), Fact::Count(metric)).is_some();
                writeln!(out, "1 {} {}", missing(var), u8::from(site)).unwrap();
                for child in path.call.into_iter().chain(path.next) {
                    writeln!(out, "1 {} {}", missing(var), missing(child)).unwrap();
                }
            }
        }
    }
    flags(flow, out, Fact::Steps, |i| {
        matches!(analysis.steps.summary(i), Steps::Unknown(_))
    });
}

fn flags(flow: &Flow<'_>, out: &mut impl Write, fact: Fact, missing: impl Fn(usize) -> bool) {
    for i in 0..flow.program.blocks.len() {
        let parent = u8::from(missing(i));
        let local = u8::from(flow.unknown(i, fact).is_some());
        writeln!(out, "1 {parent} {local}").unwrap();
        for path in &flow.paths[Exit::Prefix.at(i)] {
            if let Some(child) = path.next.or(path.call) {
                writeln!(out, "1 {parent} {}", u8::from(missing(block(child)))).unwrap();
            }
        }
    }
}

fn example(function: NodeId, callee: NodeId, mask: u8) -> Body {
    let id = |index| BlockId { function, index };
    let make = |events, end| Block {
        site: None,
        events,
        end,
    };
    let event = if mask & 1 == 0 {
        Event::Count(Metric::Copy)
    } else {
        Event::Unknown(Fact::Count(Metric::Copy), UnknownReason::MissingDropGlue)
    };
    // the entry reaches every block so every free transfer is in scope for the query
    Body {
        return_budget: (mask & 2 != 0).then_some(ReturnBudget {
            limit: 3,
            failure: id(2),
        }),
        blocks: vec![
            make(
                vec![],
                End::Branch(
                    Edge::Normal(id(1)),
                    (2..=5).map(|i| Edge::Normal(id(i))).collect(),
                ),
            ),
            make(vec![event], End::Return),
            make(vec![Event::Count(Metric::Allocation)], End::Unwind),
            make(
                vec![],
                End::Tick {
                    success: id(0),
                    failure: id(if mask & 4 != 0 { 3 } else { 1 }),
                },
            ),
            make(
                vec![],
                End::Call {
                    callee,
                    normal: Some(id(if mask & 8 != 0 { 4 } else { 1 })),
                    unwind: id(if mask & 16 != 0 { 3 } else { 2 }),
                },
            ),
            make(vec![Event::Count(Metric::Relocation)], End::Stop),
        ],
    }
}

#[test]
#[ignore = "requires Lean"]
fn lean_certificates() {
    let mut builder = GraphBuilder::new();
    let [a, b] = ["a", "b"].map(|name| {
        let id = builder.intern(name, Owner::Local);
        builder
            .describe(
                id,
                NodeBody::Analyzed {
                    observations: vec![],
                    edges: vec![],
                },
            )
            .unwrap();
        id
    });
    let graph = builder.finish().unwrap();
    let mut child = Command::new("lean")
        .args(["--run", "tests/bounds/Bounds.lean"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut out = BufWriter::new(child.stdin.take().unwrap());
        for mask in 0..64 {
            let mut bodies = vec![(a, example(a, b, mask))];
            if mask < 32 {
                bodies.push((b, example(b, a, !mask)));
            }
            let program = Program::new(&graph, bodies).unwrap();
            replay(&Flow::new(&program), &mut out);
        }
        // exercise both growing and forwarding cycles with two simultaneous
        // guards. Include paths that can overflow before the guard runs
        for left in [0, 1, 3, u64::MAX] {
            for right in [0, 2, 4, u64::MAX] {
                for growing in [false, true] {
                    let mut first = example(a, b, 2);
                    let mut second = example(b, a, 2);
                    first.return_budget.as_mut().unwrap().limit = left;
                    second.return_budget.as_mut().unwrap().limit = right;
                    first.blocks[1].events = vec![Event::Count(Metric::Allocation); 3];
                    if growing {
                        second.blocks[4]
                            .events
                            .push(Event::Count(Metric::Allocation));
                    }
                    let program = Program::new(&graph, [(a, first), (b, second)]).unwrap();
                    replay(&Flow::new(&program), &mut out);
                }
            }
        }
        out.flush().unwrap();
    }
    assert!(child.wait().unwrap().success());
}

#[test]
fn all_four_node_graphs() {
    // each bit selects one ordered pair, including the four self-loops
    for mask in 0..=u16::MAX {
        let mut edges = vec![vec![]; 4];
        for (from, links) in edges.iter_mut().enumerate() {
            for to in 0..4 {
                if mask & (1 << (4 * from + to)) != 0 {
                    links.push(Link { to, descend: false });
                }
            }
        }
        let components = Components::new(&edges);
        let mut reach = [[false; 4]; 4];
        for (start, seen) in reach.iter_mut().enumerate() {
            let mut fringe = vec![start];
            while let Some(i) = fringe.pop() {
                if !seen[i] {
                    seen[i] = true;
                    fringe.extend(edges[i].iter().map(|edge| edge.to));
                }
            }
        }
        for (from, row) in reach.iter().enumerate() {
            for (to, &forward) in row.iter().enumerate() {
                assert_eq!(
                    components.internal(from, to),
                    forward && reach[to][from],
                    "graph {mask}, pair {from} {to}"
                );
                if forward {
                    assert!(
                        components.group[from] >= components.group[to],
                        "graph {mask}, rank {from} {to}"
                    );
                }
            }
        }
    }
}
