//! Bound engine controls, explicit path search and scaling measurements

#[path = "bounds/scale.rs"]
mod scale;
#[path = "bounds/search.rs"]
mod search;

use std::num::NonZeroU32;

use bloodlust_checker::{
    bounds::{
        Block, BlockId, Body, Bound, Counts, Edge, End, Event, Fact, InputError, Metric, Program,
        ReturnBudget, Returns, Steps, Unknown, analyze,
    },
    graph::{Graph, GraphBuilder, NodeBody, NodeId, Owner, SourceLocation, UnknownReason},
};

const A: Event = Event::Count(Metric::Allocation);
const C: Event = Event::Count(Metric::Copy);
const R: Event = Event::Count(Metric::Relocation);
const UNKNOWN: Event = Event::Unknown(Fact::Count(Metric::Copy), UnknownReason::OpaqueDependency);

fn instances(count: usize) -> (Graph, Vec<NodeId>) {
    let mut builder = GraphBuilder::new();
    let mut ids = vec![];
    for i in 0..count {
        let id = builder.intern(i.to_string(), Owner::Local);
        builder
            .describe(
                id,
                NodeBody::Analyzed {
                    observations: vec![],
                    edges: vec![],
                },
            )
            .unwrap();
        ids.push(id);
    }
    (builder.finish().unwrap(), ids)
}

fn id(function: NodeId, index: usize) -> BlockId {
    BlockId { function, index }
}

fn branch(function: NodeId, first: usize, rest: &[usize]) -> End {
    End::Branch(
        Edge::Normal(id(function, first)),
        rest.iter()
            .map(|&i| Edge::Normal(id(function, i)))
            .collect(),
    )
}

fn call(f: NodeId, callee: NodeId, normal: usize, unwind: usize) -> End {
    End::Call {
        callee,
        normal: Some(id(f, normal)),
        unwind: id(f, unwind),
    }
}

fn tick(f: NodeId, success: usize, failure: usize) -> End {
    End::Tick {
        success: id(f, success),
        failure: id(f, failure),
    }
}

fn block(events: &[Event], end: End) -> Block {
    Block {
        events: events.to_vec(),
        end,
        site: None,
    }
}

fn body(blocks: Vec<Block>) -> Body {
    Body {
        blocks,
        return_budget: None,
    }
}

#[test]
fn descriptions_resolve_in_exactly_one_frame() {
    let (graph, ids) = instances(2);
    let (f, g) = (ids[0], ids[1]);
    let foreign = instances(3).1[2];
    let leaf = body(vec![block(&[], End::Return)]);
    let invalid = |bodies| Program::new(&graph, bodies).err().unwrap();
    assert_eq!(
        invalid(vec![(f, leaf.clone()), (f, leaf.clone())]),
        InputError::Duplicate(f)
    );
    assert_eq!(invalid(vec![(foreign, leaf)]), InputError::Foreign(foreign));
    assert_eq!(invalid(vec![(f, body(vec![]))]), InputError::Empty(f));
    assert_eq!(
        invalid(vec![(f, body(vec![block(&[], call(f, foreign, 0, 0))]))]),
        InputError::Foreign(foreign)
    );
    for end in [
        branch(g, 0, &[]),
        tick(g, 0, 0),
        End::Call {
            callee: g,
            normal: None,
            unwind: id(g, 0),
        },
        End::Branch(Edge::Normal(id(f, 0)), vec![Edge::Unwind(id(g, 0))]),
    ] {
        assert_eq!(
            invalid(vec![(f, body(vec![block(&[], end)]))]),
            InputError::Target(id(f, 0), id(g, 0))
        );
    }
    for end in [
        branch(f, 0, &[1]),
        tick(f, 0, 1),
        call(f, g, 1, 0),
        call(f, g, 0, 1),
    ] {
        assert_eq!(
            invalid(vec![(f, body(vec![block(&[], end)]))]),
            InputError::Target(id(f, 0), id(f, 1))
        );
    }
    let input = Program::new(&graph, [(f, body(vec![block(&[A], call(f, g, 0, 0))]))]).unwrap();
    let analysis = analyze(&input);
    for entry in [f, g] {
        let result = analysis.summary(entry);
        for count in [
            result.prefixes.allocations,
            result.prefixes.copies,
            result.prefixes.relocations,
        ] {
            assert_eq!(count, Bound::Unknown(Unknown::Missing(g)));
        }
        assert_eq!(result.steps, Steps::Unknown(Unknown::Missing(g)));
    }
    assert_eq!(analysis.unticked(f).len(), 1);
    assert_eq!(analysis.unticked(f)[0].witness.path, [id(f, 0), id(f, 0)]);
    let absent = analyze(&Program::new(&graph, []).unwrap());
    assert_eq!(
        absent.summary(g).prefixes.copies,
        Bound::Unknown(Unknown::Missing(g))
    );
    assert!(input.block(id(f, 1)).is_none());
    assert!(input.block(id(g, 0)).is_none());
}

#[test]
fn irreducible_loops_keep_all_transfers_and_locations() {
    let (graph, ids) = instances(1);
    let f = ids[0];
    let mut blocks = vec![
        block(&[A], branch(f, 1, &[2, 4])),
        block(&[C], branch(f, 2, &[3])),
        block(&[], branch(f, 1, &[2, 3])),
        block(&[A, R], End::Return),
        block(&[], branch(f, 4, &[])),
        block(&[UNKNOWN], End::Return),
    ];
    let site = SourceLocation {
        file: "lib.rs".into(),
        line: NonZeroU32::new(7).unwrap(),
        column: NonZeroU32::MIN,
    };
    blocks[1].site = Some(site.clone());
    let input = Program::new(&graph, [(f, body(blocks))]).unwrap();
    let analysis = analyze(&input);
    let result = analysis.summary(f);
    assert_eq!(result.prefixes.allocations, Bound::Finite(2));
    assert_eq!(result.prefixes.relocations, Bound::Finite(1));
    let Bound::Repeated(cycle) = result.prefixes.copies else {
        panic!("{result:?}")
    };
    assert!(!cycle.recursive);
    assert_eq!(cycle.path, [id(f, 1), id(f, 2), id(f, 1)]);
    assert_eq!(input.block(cycle.path[0]).unwrap().site, Some(site));
    let mut sizes: Vec<_> = analysis
        .unticked(f)
        .iter()
        .map(|region| region.transfers.len())
        .collect();
    sizes.sort();
    assert_eq!(sizes, [1, 3]);
}

#[test]
fn recursion_can_add_work_before_or_after_a_return() {
    let (graph, ids) = instances(2);
    let (f, g) = (ids[0], ids[1]);
    let recursive = body(vec![
        block(&[], branch(f, 1, &[2, 3])),
        block(&[], tick(f, 2, 3)),
        block(&[R], call(f, g, 4, 5)),
        block(&[A], End::Return),
        block(&[C], End::Return),
        block(&[], End::Unwind),
    ]);
    let other = body(vec![
        block(&[], call(g, f, 1, 2)),
        block(&[], End::Return),
        block(&[], End::Unwind),
    ]);
    let input = Program::new(&graph, [(g, other.clone()), (f, recursive.clone())]).unwrap();
    let result = analyze(&input).summary(f);
    assert_eq!(result.prefixes.allocations, Bound::Finite(1));
    for count in [result.prefixes.copies, result.prefixes.relocations] {
        assert!(
            matches!(count, Bound::Repeated(cycle) if cycle.recursive && cycle.path.contains(&id(g, 0)))
        );
    }
    assert!(matches!(result.steps, Steps::Unticked(cycle) if cycle.recursive));
    let mut guarded = recursive;
    guarded.blocks[0].end = branch(f, 1, &[3]);
    let input = Program::new(&graph, [(g, other), (f, guarded)]).unwrap();
    assert_eq!(analyze(&input).summary(f).steps, Steps::Metered);
}

#[test]
fn two_recursive_children_can_multiply_a_base_case() {
    let (graph, ids) = instances(1);
    let f = ids[0];
    let tree = body(vec![
        block(&[], branch(f, 1, &[3])),
        block(&[], call(f, f, 2, 4)),
        block(&[], call(f, f, 4, 4)),
        block(&[C], End::Return),
        block(&[], End::Return),
    ]);
    let result = analyze(&Program::new(&graph, [(f, tree)]).unwrap()).summary(f);
    assert!(matches!(result.prefixes.copies, Bound::Repeated(cycle) if cycle.recursive));
    assert_eq!(result.prefixes.allocations, Bound::Finite(0));
}

#[test]
fn continuation_depends_on_the_matching_exit_and_its_ticks() {
    let (graph, ids) = instances(2);
    let (f, g) = (ids[0], ids[1]);
    let check = |normal, unwind, failure| {
        let caller = body(vec![
            block(&[], call(f, g, normal, unwind)),
            block(&[], End::Return),
        ]);
        let callee = body(vec![
            block(&[], tick(g, 1, failure)),
            block(&[], End::Return),
            block(&[], End::Unwind),
        ]);
        analyze(&Program::new(&graph, [(f, caller), (g, callee)]).unwrap())
            .summary(f)
            .steps
    };
    assert_eq!(check(0, 1, 2), Steps::Metered);
    assert!(matches!(check(1, 0, 2), Steps::Unticked(_)));
    assert!(matches!(check(0, 1, 1), Steps::Unticked(_)));
    assert_eq!(check(1, 0, 1), Steps::Acyclic);
}

#[test]
fn unreachable_continuations_after_divergence_do_not_count() {
    let (graph, ids) = instances(2);
    let (f, g) = (ids[0], ids[1]);
    let caller = body(vec![
        block(&[C], call(f, g, 1, 1)),
        block(&[UNKNOWN, A], branch(f, 1, &[])),
    ]);
    let callee = body(vec![block(&[R], tick(g, 0, 1)), block(&[C], End::Stop)]);
    let result = analyze(&Program::new(&graph, [(f, caller), (g, callee)]).unwrap()).summary(f);
    assert_eq!(result.steps, Steps::Metered);
    assert_eq!(result.prefixes.copies, Bound::Finite(2));
    assert_eq!(result.prefixes.allocations, Bound::Finite(0));
    assert!(matches!(result.prefixes.relocations, Bound::Repeated(cycle) if !cycle.recursive));
}

#[test]
fn a_budget_is_charged_per_normal_return_and_never_caps_unwind() {
    let (graph, ids) = instances(2);
    let (f, g) = (ids[0], ids[1]);
    let check = |limit, failure| {
        let caller = body(vec![
            block(&[], call(f, g, 1, 3)),
            block(&[], call(f, g, 2, 3)),
            block(&[A], End::Return),
            block(&[A, A], End::Unwind),
        ]);
        let callee = Body {
            return_budget: Some(ReturnBudget {
                limit,
                failure: id(g, 3),
            }),
            blocks: vec![
                block(&[], branch(g, 1, &[2])),
                block(&[A, A, C], End::Return),
                failure,
                block(&[], End::Stop),
            ],
        };
        analyze(&Program::new(&graph, [(f, caller), (g, callee)]).unwrap()).summary(f)
    };
    let twice = check(3, block(&[], End::Stop));
    assert_eq!(twice.prefixes.allocations, Bound::Finite(5));
    assert_eq!(twice.prefixes.copies, Bound::Finite(2));
    assert_eq!(
        check(2, block(&[A, A, A, A], End::Unwind))
            .prefixes
            .allocations,
        Bound::Finite(8)
    );
    assert_eq!(
        check(1, block(&[A, A, A], End::Stop)).prefixes.allocations,
        Bound::Finite(4)
    );
    assert_eq!(
        check(u64::MAX, block(&[], End::Stop)).prefixes.allocations,
        Bound::Finite(5)
    );
    let unknown = check(
        u64::MAX,
        block(
            &[Event::Unknown(
                Fact::Count(Metric::Allocation),
                UnknownReason::MissingDropGlue,
            )],
            End::Return,
        ),
    );
    assert_eq!(
        unknown.prefixes.allocations,
        Bound::Unknown(Unknown::Operation(id(g, 2), UnknownReason::MissingDropGlue))
    );
    assert_eq!(unknown.prefixes.copies, Bound::Finite(2));
}

#[test]
fn bottomless_recursion_cannot_reach_work_after_the_call() {
    let (graph, ids) = instances(1);
    let f = ids[0];
    let recursive = body(vec![
        block(&[A], call(f, f, 1, 2)),
        block(&[UNKNOWN], tick(f, 2, 2)),
        block(&[R], End::Unwind),
    ]);
    let result = analyze(&Program::new(&graph, [(f, recursive)]).unwrap()).summary(f);
    assert!(matches!(result.prefixes.allocations, Bound::Repeated(cycle) if cycle.recursive));
    assert_eq!(result.prefixes.copies, Bound::Finite(0));
    assert_eq!(result.returns, Returns::Never);
    assert_eq!(result.prefixes.relocations, Bound::Finite(0));
    assert!(matches!(result.steps, Steps::Unticked(cycle) if cycle.recursive));
}

#[test]
fn transfer_order_is_stable_across_body_orders_and_shared_callers() {
    let (graph, ids) = instances(3);
    let (f, g, h) = (ids[0], ids[1], ids[2]);
    let root = body(vec![
        block(
            &[],
            End::Branch(Edge::Normal(id(f, 1)), vec![Edge::Unwind(id(f, 2))]),
        ),
        block(&[], call(f, g, 3, 3)),
        block(&[R], call(f, h, 3, 3)),
        block(&[], End::Return),
    ]);
    let shared = body(vec![
        block(&[], branch(g, 1, &[2])),
        block(&[A], branch(g, 1, &[])),
        block(&[], call(g, h, 1, 1)),
    ]);
    let leaf = body(vec![
        block(&[], tick(h, 1, 2)),
        block(&[C], branch(h, 1, &[])),
        block(&[], End::Return),
    ]);
    let bodies = [(f, root), (g, shared), (h, leaf)];
    let forward = analyze(&Program::new(&graph, bodies.clone()).unwrap());
    let reverse = analyze(&Program::new(&graph, bodies.into_iter().rev()).unwrap());
    let result = forward.summary(f);
    assert_eq!(result.prefixes.relocations, Bound::Finite(1));
    assert!(matches!(result.prefixes.copies, Bound::Repeated(_)));
    assert!(matches!(result.prefixes.allocations, Bound::Repeated(_)));
    assert_eq!(forward.unticked(f).len(), 2);
    assert_eq!(forward.unticked(g).len(), 2);
    assert_eq!(forward.unticked(h).len(), 1);
    for entry in ids {
        assert_eq!(forward.summary(entry), reverse.summary(entry));
        assert_eq!(forward.unticked(entry), reverse.unticked(entry));
    }
}

#[test]
fn guarded_loops_have_a_normal_return_bound_but_can_exceed_it_before_panic() {
    let (graph, ids) = instances(3);
    let (f, g, h) = (ids[0], ids[1], ids[2]);
    let caller = body(vec![
        block(&[], call(f, g, 1, 3)),
        block(&[], call(f, g, 2, 3)),
        block(&[A], End::Return),
        block(&[UNKNOWN, R], End::Unwind),
    ]);
    let wrapper = Body {
        return_budget: Some(ReturnBudget {
            limit: 100,
            failure: id(g, 2),
        }),
        blocks: vec![
            block(&[], call(g, h, 1, 2)),
            block(&[C], End::Return),
            block(&[], End::Unwind),
        ],
    };
    let capped = |function, limit| Body {
        return_budget: Some(ReturnBudget {
            limit,
            failure: id(function, 3),
        }),
        blocks: vec![
            block(&[A], branch(function, 0, &[1, 2])),
            block(&[R], End::Return),
            block(&[C, C, R], End::Unwind),
            block(&[], End::Unwind),
        ],
    };
    let input = Program::new(
        &graph,
        [(f, caller.clone()), (g, wrapper), (h, capped(h, 4))],
    )
    .unwrap();
    let result = analyze(&input).summary(f);
    assert!(matches!(result.prefixes.allocations, Bound::Repeated(_)));
    assert!(matches!(result.prefixes.copies, Bound::Unknown(_)));
    assert_eq!(result.prefixes.relocations, Bound::Finite(3));
    assert_eq!(
        result.returns,
        Returns::Possible(Counts {
            allocations: Bound::Finite(9),
            copies: Bound::Finite(2),
            relocations: Bound::Finite(2),
        })
    );
    let overflow = capped(g, u64::MAX);
    let result = analyze(&Program::new(&graph, [(f, caller), (g, overflow)]).unwrap()).summary(f);
    let Returns::Possible(normal) = result.returns else {
        panic!("reachable exit")
    };
    assert_eq!(normal.allocations, Bound::Overflow);
}

#[test]
fn a_recursive_call_uses_only_an_independent_upper_bound() {
    let (graph, ids) = instances(1);
    let f = ids[0];
    let check = |work: &[Event]| {
        let recursive = Body {
            return_budget: Some(ReturnBudget {
                limit: 100,
                failure: id(f, 4),
            }),
            blocks: vec![
                block(&[], branch(f, 1, &[2])),
                block(work, call(f, f, 3, 4)),
                block(&[A, A], End::Return),
                block(&[], End::Return),
                block(&[], End::Unwind),
            ],
        };
        analyze(&Program::new(&graph, [(f, recursive)]).unwrap()).summary(f)
    };
    let neutral = check(&[]);
    assert_eq!(neutral.prefixes.allocations, Bound::Finite(2));
    assert_eq!(neutral.returns, Returns::Possible(neutral.prefixes));
    let growing = check(&[A]);
    assert!(matches!(growing.prefixes.allocations, Bound::Repeated(_)));
    let Returns::Possible(normal) = growing.returns else {
        panic!("base case returns")
    };
    // the entry cannot use its own guard to prove that the guard will pass
    assert_eq!(normal.allocations, Bound::Finite(101));
}

#[test]
fn guard_failure_preserves_the_full_cost_and_runs_each_drop_once() {
    let (graph, ids) = instances(2);
    let (f, g) = (ids[0], ids[1]);
    let guard = |failure| Body {
        return_budget: Some(ReturnBudget { limit: 1, failure }),
        blocks: vec![
            block(&[A, A], End::Return),
            block(&[], End::Unwind),
            block(&[], branch(g, 0, &[])),
        ],
    };
    for failure in [id(f, 1), id(g, 3)] {
        assert!(
            matches!(Program::new(&graph, [(g, guard(failure))]), Err(InputError::Target(_, to)) if to == failure)
        );
    }
    assert!(
        matches!(Program::new(&graph, [(g, guard(id(g, 2)))]), Err(InputError::ReturningFailure(at)) if at == id(g,0))
    );
    // the two successors model the same parameter drop on success and on failure
    let wrapper = body(vec![
        block(&[], call(f, g, 1, 2)),
        block(&[A], End::Return),
        block(&[A], End::Unwind),
    ]);
    let analysis = analyze(&Program::new(&graph, [(g, guard(id(g, 1))), (f, wrapper)]).unwrap());
    assert_eq!(analysis.summary(g).prefixes.allocations, Bound::Finite(2));
    let caller = analysis.summary(f);
    assert_eq!(caller.prefixes.allocations, Bound::Finite(3));
    let Returns::Possible(normal) = caller.returns else {
        panic!("structural return")
    };
    assert_eq!(normal.allocations, Bound::Finite(2));
}

#[test]
fn recursive_guards_keep_the_proofs_of_lower_callees() {
    let (graph, ids) = instances(2);
    let (f, h) = (ids[0], ids[1]);
    for (tree, limit) in [(true, 0), (false, 4)] {
        for own in [None, Some(1000)] {
            let caller = Body {
                return_budget: own.map(|limit| ReturnBudget {
                    limit,
                    failure: id(f, 4),
                }),
                blocks: vec![
                    block(&[], branch(f, 1, &[2, 3])),
                    block(&[], call(f, f, if tree { 0 } else { 3 }, 4)),
                    block(&[], call(f, h, 3, 4)),
                    block(&[], End::Return),
                    block(&[], End::Unwind),
                ],
            };
            let helper = Body {
                return_budget: Some(ReturnBudget {
                    limit,
                    failure: id(h, 2),
                }),
                blocks: vec![
                    block(&[A], branch(h, 0, &[1])),
                    block(&[], End::Return),
                    block(&[], End::Unwind),
                ],
            };
            let analysis = analyze(&Program::new(&graph, [(f, caller), (h, helper)]).unwrap());
            let Returns::Possible(normal) = analysis.summary(f).returns else {
                panic!("base case returns")
            };
            assert_eq!(
                normal.allocations,
                Bound::Finite(limit),
                "tree {tree}, own {own:?}"
            );
        }
    }
}

#[test]
fn adding_a_loose_guard_keeps_the_tighter_guard_in_the_same_cycle() {
    let (graph, ids) = instances(2);
    let (f, g) = (ids[0], ids[1]);
    for loose in [None, Some(u64::MAX), Some(100), Some(2)] {
        let caller = Body {
            return_budget: Some(ReturnBudget {
                limit: 1,
                failure: id(f, 2),
            }),
            blocks: vec![
                block(&[], call(f, g, 1, 2)),
                block(&[], End::Return),
                block(&[], End::Unwind),
            ],
        };
        let callee = Body {
            return_budget: loose.map(|limit| ReturnBudget {
                limit,
                failure: id(g, 3),
            }),
            blocks: vec![
                block(&[], branch(g, 1, &[2])),
                block(&[A], call(g, f, 2, 3)),
                block(&[], End::Return),
                block(&[], End::Unwind),
            ],
        };
        let analysis = analyze(&Program::new(&graph, [(f, caller), (g, callee)]).unwrap());
        for entry in [f, g] {
            let Returns::Possible(normal) = analysis.summary(entry).returns else {
                panic!("base case returns")
            };
            assert_eq!(normal.allocations, Bound::Finite(2), "loose {loose:?}");
        }
    }
}

#[test]
fn catching_a_guard_panic_can_add_a_new_return_path() {
    let (graph, ids) = instances(2);
    let (f, g) = (ids[0], ids[1]);
    let check = |limit: Option<u64>| {
        let caller = body(vec![
            block(&[], call(f, g, 1, 2)),
            block(&[], End::Return),
            block(&[A], End::Return),
        ]);
        let callee = Body {
            return_budget: limit.map(|limit| ReturnBudget {
                limit,
                failure: id(g, 1),
            }),
            blocks: vec![block(&[A, A], End::Return), block(&[], End::Unwind)],
        };
        let program = Program::new(&graph, [(f, caller), (g, callee)]).unwrap();
        let Returns::Possible(returned) = analyze(&program).summary(f).returns else {
            panic!("the caller catches the panic")
        };
        returned.allocations
    };
    assert_eq!(check(None), Bound::Finite(2));
    assert_eq!(check(Some(1)), Bound::Finite(3));
    assert_eq!(check(Some(0)), Bound::Finite(3));
}
