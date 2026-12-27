//! Interpret paths with an explicit call stack. The random call graph is acyclic,
//! so a previously visited configuration on this path closes a repeatable loop.
//! After a loop, try every simple suffix too. This separates cycles that can
//! reach a normal return from work that can only run before unwind or divergence

use std::iter;

use super::{
    A, BlockId, Body, Bound, C, Counts, Edge, End, Event, Fact, Metric, Program, R, ReturnBudget,
    Returns, Steps, UNKNOWN, UnknownReason, analyze, block, body, branch, call, id, instances,
    tick,
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Amount {
    Finite(u128),
    Repeated,
}

impl Default for Amount {
    fn default() -> Self {
        Self::Finite(0)
    }
}

impl Amount {
    fn plus(self, extra: u128) -> Self {
        match self {
            Self::Finite(n) => Self::Finite(n + extra),
            Self::Repeated => Self::Repeated,
        }
    }
}

#[derive(Clone, Default)]
struct Totals {
    events: [Amount; 3],
    unknown: [bool; 4],
    ticks: usize,
}

impl Totals {
    fn include(&mut self, other: &Self) {
        for i in 0..3 {
            self.events[i] = self.events[i].max(other.events[i]);
        }
        for i in 0..4 {
            self.unknown[i] |= other.unknown[i];
        }
    }

    fn check(&self, actual: &Counts, details: &impl Fn() -> String) {
        for (i, count) in [&actual.allocations, &actual.copies, &actual.relocations]
            .into_iter()
            .enumerate()
        {
            if self.unknown[i] {
                assert!(
                    matches!(count, Bound::Unknown(_)),
                    "unknown {i}: {count:?} {}",
                    details()
                );
            } else if let Amount::Finite(n) = self.events[i] {
                assert_eq!(
                    count,
                    &u64::try_from(n).map_or(Bound::Overflow, Bound::Finite),
                    "count {i}: {}",
                    details()
                );
            } else {
                assert!(
                    matches!(count, Bound::Repeated(w) if !w.recursive && w.path.len() >= 2 && w.path.first() == w.path.last()),
                    "repetition {i}: {count:?} {}",
                    details()
                );
            }
        }
    }
}

#[derive(Clone)]
struct Frame {
    site: BlockId,
    requests: Amount,
}

#[derive(Clone)]
struct State {
    pc: BlockId,
    stack: Vec<Frame>,
    totals: Totals,
    suffix: bool,
}

#[derive(Default)]
struct Search<'a> {
    completed: &'a [Option<Amount>],
    prefixes: Totals,
    returns: Option<Totals>,
    cycle: bool,
    uncharged: bool,
}

const METRICS: [Metric; 3] = [Metric::Allocation, Metric::Copy, Metric::Relocation];

fn metric_index(metric: Metric) -> usize {
    METRICS.iter().position(|&m| metric == m).unwrap()
}

impl Search<'_> {
    fn visit(&mut self, bodies: &[Body], mut state: State, path: &mut Vec<State>) {
        if let Some(start) = path.iter().find(|prev| {
            prev.pc == state.pc
                && prev
                    .stack
                    .iter()
                    .map(|f| f.site)
                    .eq(state.stack.iter().map(|f| f.site))
        }) {
            if state.suffix {
                return;
            }
            self.cycle = true;
            self.uncharged |= start.totals.ticks == state.totals.ticks;
            for i in 0..3 {
                if state.totals.events[i] > start.totals.events[i] {
                    state.totals.events[i] = Amount::Repeated;
                }
            }
            state.suffix = true;
            self.visit(bodies, state, &mut vec![]);
            return;
        }
        path.push(state.clone());
        let current = &bodies[state.pc.function.index()];
        let block = &current.blocks[state.pc.index];
        for event in &block.events {
            match *event {
                Event::Count(m) => {
                    let total = &mut state.totals.events[metric_index(m)];
                    *total = total.plus(1);
                }
                Event::Unknown(Fact::Count(m), _) => state.totals.unknown[metric_index(m)] = true,
                Event::Unknown(Fact::Steps, _) => state.totals.unknown[3] = true,
            }
        }
        self.prefixes.include(&state.totals);
        match &block.end {
            End::Return | End::Unwind => {
                if block.end == End::Return
                    && let Some(guard) = current.return_budget
                {
                    let mut failed = state.clone();
                    failed.pc = guard.failure;
                    self.visit(bodies, failed, path);
                }
                if let Some(frame) = state.stack.pop() {
                    let caller = &bodies[frame.site.function.index()].blocks[frame.site.index];
                    let End::Call { normal, unwind, .. } = caller.end else {
                        unreachable!()
                    };
                    if block.end == End::Unwind {
                        state.pc = unwind;
                        self.visit(bodies, state, path);
                    } else if let Some(pc) = normal {
                        if let Some(ReturnBudget { limit, .. }) = current.return_budget {
                            let proved = self.completed[state.pc.function.index()].unwrap();
                            let cost = match proved {
                                Amount::Finite(n) if n < u128::from(limit) => n,
                                _ => u128::from(limit),
                            };
                            state.totals.events[0] = frame.requests.plus(cost);
                        }
                        state.pc = pc;
                        self.visit(bodies, state, path);
                    }
                } else if block.end == End::Return {
                    self.returns.get_or_insert_default().include(&state.totals);
                }
            }
            End::Call { callee, .. } => {
                state.stack.push(Frame {
                    site: state.pc,
                    requests: state.totals.events[0],
                });
                state.pc = id(*callee, 0);
                self.visit(bodies, state, path);
            }
            End::Tick { success, failure } => {
                state.pc = *failure;
                self.visit(bodies, state.clone(), path);
                state.pc = *success;
                state.totals.ticks += 1;
                self.visit(bodies, state, path);
            }
            End::Branch(first, rest) => {
                for edge in iter::once(first).chain(rest) {
                    let (Edge::Normal(to) | Edge::Unwind(to)) = edge;
                    state.pc = *to;
                    self.visit(bodies, state.clone(), path);
                }
            }
            End::Stop => {}
        }
        path.pop();
    }
}

struct Random(u64);

impl Random {
    fn pick(&mut self, count: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 as usize) % count
    }

    fn block(&mut self, ids: &[super::NodeId], i: usize, n: usize) -> super::Block {
        let f = ids[i];
        let (x, y) = (self.pick(n), self.pick(n));
        let end = match self.pick(12) {
            0 | 1 => End::Return,
            2 => End::Unwind,
            3 => End::Stop,
            4 | 5 => tick(f, x, y),
            6..=9 if i + 1 < ids.len() => call(f, ids[i + 1], x, y),
            10 => branch(f, x, &[]),
            _ => branch(f, x, &[y]),
        };
        let events: &[Event] = match self.pick(14) {
            0 | 1 => &[A],
            2 => &[C],
            3 => &[R],
            4 => &[C, C, R],
            5 => &[A, C],
            6 => &[UNKNOWN],
            7 => &[Event::Unknown(Fact::Steps, UnknownReason::OpaqueDependency)],
            8 => &[Event::Unknown(
                Fact::Count(Metric::Allocation),
                UnknownReason::MissingDropGlue,
            )],
            _ => &[],
        };
        block(events, end)
    }
}

#[test]
fn random_paths() {
    let (graph, ids) = instances(3);
    let mut rng = Random(0x5eab_0a6a_8f03_ca17);
    for case in 0..12_000 {
        let mut bodies: Vec<_> = (0..ids.len())
            .map(|i| {
                let n = 1 + rng.pick(4);
                let mut description = body((0..n).map(|_| rng.block(&ids, i, n)).collect());
                let limit = match rng.pick(10) {
                    0 => Some(u64::MAX),
                    1 => Some(0),
                    2 => Some(3),
                    _ => None,
                };
                if let Some(limit) = limit {
                    description.return_budget = Some(ReturnBudget {
                        limit,
                        failure: id(ids[i], n),
                    });
                    description.blocks.push(block(&[R], End::Unwind));
                }
                description
            })
            .collect();
        // keep the overflow boundary in the sample even with tighter call costs
        if case % 100 == 0 {
            let (f, g) = (ids[0], ids[1]);
            bodies[0] = body(vec![
                block(&[A], call(f, g, 1, 2)),
                block(&[], End::Return),
                block(&[], End::Unwind),
            ]);
            bodies[1] = Body {
                blocks: vec![
                    block(&[A], branch(g, 0, &[1])),
                    block(&[], End::Return),
                    block(&[], End::Unwind),
                ],
                return_budget: Some(ReturnBudget {
                    limit: u64::MAX - rng.pick(3) as u64,
                    failure: id(g, 2),
                }),
            };
        }
        let program = Program::new(&graph, ids.iter().copied().zip(bodies.clone())).unwrap();
        let analysis = analyze(&program);
        let mut completed = vec![None; ids.len()];
        for &entry in ids.iter().rev() {
            let mut expected = Search {
                completed: &completed,
                ..Search::default()
            };
            let start = State {
                pc: id(entry, 0),
                stack: vec![],
                totals: Totals::default(),
                suffix: false,
            };
            expected.visit(&bodies, start, &mut vec![]);
            let actual = analysis.summary(entry);
            let details = || format!("case {case}, entry {entry:?}, {bodies:?}");
            expected.prefixes.check(&actual.prefixes, &details);
            match (&expected.returns, &actual.returns) {
                (Some(found), Returns::Possible(normal)) => found.check(normal, &details),
                (None, Returns::Never) => {}
                _ => panic!("return feasibility: {}", details()),
            }
            assert_eq!(
                !analysis.unticked(entry).is_empty(),
                expected.uncharged,
                "cycles: {}",
                details()
            );
            let correct = match actual.steps {
                Steps::Unknown(_) => expected.prefixes.unknown[3],
                Steps::Unticked(_) => !expected.prefixes.unknown[3] && expected.uncharged,
                Steps::Metered => {
                    !expected.prefixes.unknown[3] && expected.cycle && !expected.uncharged
                }
                Steps::Acyclic => !expected.prefixes.unknown[3] && !expected.cycle,
            };
            assert!(correct, "steps: {:?} {}", actual.steps, details());
            completed[entry.index()] = expected.returns.map(|totals| totals.events[0]);
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Arm {
    target: usize,
    before: bool,
    after: bool,
    charge: bool,
}

#[derive(Default)]
struct Nesting {
    maximum: u64,
    repeats: bool,
    cycle: bool,
    free_cycle: bool,
}

impl Nesting {
    // every function can stop with one copy, so even work after a recursive call
    // can always run when the stack unwinds normally
    fn descend(
        &mut self,
        arms: &[Vec<Arm>],
        f: usize,
        copies: u64,
        ticks: usize,
        path: &mut Vec<(usize, u64, usize)>,
    ) {
        if let Some(&(_, previous, charges)) = path.iter().find(|&&(g, _, _)| f == g) {
            self.repeats |= previous < copies;
            self.cycle = true;
            self.free_cycle |= charges == ticks;
            return;
        }
        self.maximum = self.maximum.max(copies + 1);
        path.push((f, copies, ticks));
        for arm in &arms[f] {
            self.descend(
                arms,
                arm.target,
                copies + u64::from(arm.before) + u64::from(arm.after),
                ticks + usize::from(arm.charge),
                path,
            );
        }
        path.pop();
    }
}

#[test]
fn random_recursion() {
    let (graph, ids) = instances(4);
    let mut rng = Random(0x291a_47bd_1cdc_e011);
    for case in 0..2_000 {
        let arms: Vec<Vec<_>> = ids
            .iter()
            .map(|_| {
                (0..rng.pick(4))
                    .map(|_| Arm {
                        target: rng.pick(ids.len()),
                        before: rng.pick(4) == 0,
                        after: rng.pick(4) == 0,
                        charge: rng.pick(2) == 0,
                    })
                    .collect()
            })
            .collect();
        let bodies = ids.iter().zip(&arms).map(|(&f, alternatives)| {
            let mut choices = vec![];
            let mut blocks = vec![
                block(&[], End::Stop),
                block(&[C], End::Return),
                block(&[], End::Unwind),
            ];
            for arm in alternatives {
                let at = blocks.len();
                choices.push(at);
                let entry = if arm.charge {
                    tick(f, at + 1, 1)
                } else {
                    branch(f, at + 1, &[])
                };
                blocks.push(block(&[], entry));
                blocks.push(block(
                    if arm.before { &[C] } else { &[] },
                    call(f, ids[arm.target], at + 2, 2),
                ));
                blocks.push(block(if arm.after { &[C] } else { &[] }, End::Return));
            }
            blocks[0].end = branch(f, 1, &choices);
            (f, body(blocks))
        });
        let analysis = analyze(&Program::new(&graph, bodies).unwrap());
        for &f in &ids {
            let mut expected = Nesting::default();
            expected.descend(&arms, f.index(), 0, 0, &mut vec![]);
            let result = analysis.summary(f);
            let Returns::Possible(returned) = result.returns else {
                panic!("missing base case {case}, {f:?}, {arms:?}")
            };
            assert_eq!(returned.allocations, Bound::Finite(0));
            assert_eq!(returned.relocations, Bound::Finite(0));
            if expected.repeats {
                assert!(
                    matches!(returned.copies, Bound::Repeated(cycle) if cycle.recursive),
                    "case {case}, {f:?}, {arms:?}"
                );
            } else {
                assert_eq!(
                    returned.copies,
                    Bound::Finite(expected.maximum),
                    "case {case}, {f:?}, {arms:?}"
                );
            }
            if expected.repeats {
                assert!(
                    matches!(result.prefixes.copies, Bound::Repeated(cycle) if cycle.recursive),
                    "case {case}, {f:?}, {arms:?}"
                );
            } else {
                assert_eq!(
                    result.prefixes.copies,
                    Bound::Finite(expected.maximum),
                    "case {case}, {f:?}, {arms:?}"
                );
            }
            if expected.free_cycle {
                assert!(
                    matches!(result.steps, Steps::Unticked(cycle) if cycle.recursive),
                    "case {case}, {f:?}, {arms:?}"
                );
            } else {
                assert_eq!(
                    result.steps,
                    if expected.cycle {
                        Steps::Metered
                    } else {
                        Steps::Acyclic
                    },
                    "case {case}, {f:?}, {arms:?}"
                );
            }
        }
    }
}

// expand all choices of one more level of the call tree. Every instance
// has a base case. A finite maximum needs at most five consecutive unguarded
// levels: repeating an instance between guards either adds nothing or can
// add work arbitrarily often. Even a full binary tree of that depth with
// three local events per node and seven per guarded leaf costs less than 512
const UNBOUNDED: u64 = 512;

#[derive(Debug)]
struct Choice {
    local: u64,
    calls: Vec<usize>,
}

fn expand(choices: &[Vec<Choice>], limits: &[Option<u64>]) -> Vec<u64> {
    let mut previous = vec![0; choices.len()];
    loop {
        let next: Vec<_> = choices
            .iter()
            .map(|arms| {
                arms.iter()
                    .map(|arm| {
                        let mut cost = arm.local;
                        for &callee in &arm.calls {
                            cost += previous[callee].min(limits[callee].unwrap_or(UNBOUNDED));
                        }
                        cost.min(UNBOUNDED)
                    })
                    .max()
                    .unwrap()
            })
            .collect();
        if previous == next {
            return next;
        }
        previous = next;
    }
}

#[test]
fn random_guarded_recursion() {
    let (graph, ids) = instances(5);
    let mut rng = Random(0xdb2e_8f66_450c_c12b);
    for case in 0..2_000 {
        let choices: Vec<Vec<Choice>> = ids
            .iter()
            .map(|_| {
                let mut arms = vec![Choice {
                    local: rng.pick(4) as u64,
                    calls: vec![],
                }];
                for _ in 0..rng.pick(4) {
                    arms.push(Choice {
                        local: if rng.pick(3) == 0 {
                            rng.pick(4) as u64
                        } else {
                            0
                        },
                        calls: (0..1 + rng.pick(2)).map(|_| rng.pick(ids.len())).collect(),
                    });
                }
                arms
            })
            .collect();
        let mut limits: Vec<_> = ids
            .iter()
            .map(|_| (rng.pick(2) == 0).then(|| rng.pick(8) as u64))
            .collect();
        let change = rng.pick(ids.len());
        let added = 1 + rng.pick(7) as u64;
        let lowered = rng.pick(added as usize) as u64;
        let mut previous = vec![UNBOUNDED; ids.len()];
        for limit in [None, Some(added), Some(lowered)] {
            limits[change] = limit;
            let descriptions = ids.iter().enumerate().map(|(i, &f)| {
                let mut blocks = vec![block(&[], End::Stop), block(&[], End::Unwind)];
                let mut starts = vec![];
                for arm in &choices[i] {
                    starts.push(blocks.len());
                    for &callee in &arm.calls {
                        blocks.push(block(&[], call(f, ids[callee], blocks.len() + 1, 1)));
                    }
                    blocks.push(block(&[A; 3][..arm.local as usize], End::Return));
                }
                blocks[0].end = branch(f, starts[0], &starts[1..]);
                let return_budget = limits[i].map(|limit| ReturnBudget {
                    limit,
                    failure: id(f, 1),
                });
                (
                    f,
                    Body {
                        blocks,
                        return_budget,
                    },
                )
            });
            let analysis = analyze(&Program::new(&graph, descriptions).unwrap());
            let expected = expand(&choices, &limits);
            for (i, &entry) in ids.iter().enumerate() {
                let Returns::Possible(normal) = analysis.summary(entry).returns else {
                    panic!("case {case}, no base case")
                };
                let actual = match normal.allocations {
                    Bound::Finite(n) if n < UNBOUNDED => n,
                    Bound::Repeated(_) => UNBOUNDED,
                    other => panic!("case {case}, unexpected {other:?}"),
                };
                assert_eq!(
                    actual, expected[i],
                    "case {case}, entry {i}, {limits:?}, {choices:?}"
                );
                assert!(
                    actual <= previous[i],
                    "case {case}, raised bound at {i}, {limits:?}, {choices:?}"
                );
                previous[i] = actual;
            }
        }
    }
}
