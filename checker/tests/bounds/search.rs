//! Interpret paths with an explicit call stack. The random call graph is acyclic,
//! so a previously visited configuration on this path closes a repeatable loop.
//! Trying every simple prefix and each closing edge suffices for nonnegative costs

use std::iter;

use super::{
    A, BlockId, Body, Bound, C, Edge, End, Event, Fact, Metric, Program, R, Steps, UNKNOWN,
    UnknownReason, analyze, block, body, branch, call, id, instances, tick,
};

#[derive(Clone, Default)]
struct Totals {
    events: [u128; 3],
    ticks: usize,
}

#[derive(Clone)]
struct Frame {
    site: BlockId,
    requests: u128,
}

#[derive(Clone)]
struct State {
    pc: BlockId,
    stack: Vec<Frame>,
    totals: Totals,
}

#[derive(Default)]
struct Search {
    high: [u128; 3],
    repeated: [bool; 3],
    unknown: [bool; 4],
    cycle: bool,
    uncharged: bool,
}

const METRICS: [Metric; 3] = [Metric::Allocation, Metric::Copy, Metric::Relocation];

fn metric_index(metric: Metric) -> usize {
    METRICS.iter().position(|&m| metric == m).unwrap()
}

impl Search {
    fn visit(&mut self, bodies: &[Body], mut state: State, path: &mut Vec<State>) {
        if let Some(start) = path.iter().find(|prev| {
            prev.pc == state.pc
                && prev
                    .stack
                    .iter()
                    .map(|f| f.site)
                    .eq(state.stack.iter().map(|f| f.site))
        }) {
            self.cycle = true;
            self.uncharged |= start.totals.ticks == state.totals.ticks;
            for i in 0..3 {
                self.repeated[i] |= state.totals.events[i] > start.totals.events[i];
            }
            return;
        }
        path.push(state.clone());
        let current = &bodies[state.pc.function.index()];
        let block = &current.blocks[state.pc.index];
        for event in &block.events {
            match *event {
                Event::Count(m) => state.totals.events[metric_index(m)] += 1,
                Event::Unknown(Fact::Count(m), _) => self.unknown[metric_index(m)] = true,
                Event::Unknown(Fact::Steps, _) => self.unknown[3] = true,
            }
        }
        for i in 0..3 {
            self.high[i] = self.high[i].max(state.totals.events[i]);
        }
        match &block.end {
            End::Return | End::Unwind => {
                if let Some(frame) = state.stack.pop() {
                    let caller = &bodies[frame.site.function.index()].blocks[frame.site.index];
                    let End::Call { normal, unwind, .. } = caller.end else {
                        unreachable!()
                    };
                    if block.end == End::Unwind {
                        state.pc = unwind;
                        self.visit(bodies, state, path);
                    } else if let Some(pc) = normal {
                        if let Some(limit) = current.return_budget {
                            state.totals.events[0] = frame.requests + u128::from(limit);
                        }
                        state.pc = pc;
                        self.visit(bodies, state, path);
                    }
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
        let bodies: Vec<_> = (0..ids.len())
            .map(|i| {
                let n = 1 + rng.pick(4);
                let mut description = body((0..n).map(|_| rng.block(&ids, i, n)).collect());
                description.return_budget = match rng.pick(10) {
                    0 => Some(u64::MAX),
                    1 => Some(0),
                    2 => Some(3),
                    _ => None,
                };
                description
            })
            .collect();
        let program = Program::new(&graph, ids.iter().copied().zip(bodies.clone())).unwrap();
        let analysis = analyze(&program);
        for &entry in &ids {
            let mut expected = Search::default();
            let start = State {
                pc: id(entry, 0),
                stack: vec![],
                totals: Totals::default(),
            };
            expected.visit(&bodies, start, &mut vec![]);
            let actual = analysis.summary(entry);
            let details = || format!("case {case}, entry {entry:?}, {bodies:?}");
            for (i, count) in [&actual.allocations, &actual.copies, &actual.relocations]
                .into_iter()
                .enumerate()
            {
                if expected.unknown[i] {
                    assert!(
                        matches!(count, Bound::Unknown(_)),
                        "unknown {i}: {count:?} {}",
                        details()
                    );
                } else if expected.repeated[i] {
                    assert!(
                        matches!(count, Bound::Repeated(w) if !w.recursive && w.path.len() >= 2 && w.path.first() == w.path.last()),
                        "repetition {i}: {count:?} {}",
                        details()
                    );
                } else {
                    let finite =
                        u64::try_from(expected.high[i]).map_or(Bound::Overflow, Bound::Finite);
                    assert_eq!(count, &finite, "count {i}: {}", details());
                }
            }
            assert_eq!(
                !analysis.unticked(entry).is_empty(),
                expected.uncharged,
                "cycles: {}",
                details()
            );
            let correct = match actual.steps {
                Steps::Unknown(_) => expected.unknown[3],
                Steps::Unticked(_) => !expected.unknown[3] && expected.uncharged,
                Steps::Metered => !expected.unknown[3] && expected.cycle && !expected.uncharged,
                Steps::Acyclic => !expected.unknown[3] && !expected.cycle,
            };
            assert!(correct, "steps: {:?} {}", actual.steps, details());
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
            if expected.repeats {
                assert!(
                    matches!(result.copies, Bound::Repeated(cycle) if cycle.recursive),
                    "case {case}, {f:?}, {arms:?}"
                );
            } else {
                assert_eq!(
                    result.copies,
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
