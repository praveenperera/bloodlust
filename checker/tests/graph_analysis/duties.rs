//! Places that lose a value which must be finished, compared with an independent reference
//!
//! The reference relaxes distances until nothing changes, and it judges each call out of the checked
//! crate on its own

use std::collections::BTreeMap;

use bloodlust_checker::{
    graph::{
        NodeId, Owner, Site, UnknownReason,
        duty::{Body, Custody, CustodyBuilder, Escape, Loss, LossReason, Passage, Transfer},
    },
    policy::Followed,
    report::{DiagnosticCode, LostValue},
};

use super::{Random, site};

/// Position of a function, and whether the thread unwinds
type State = (usize, bool);

/// Source line and column, whether the loss is certain, and the functions on both sides of the place
type Expected = (Option<(u32, u32)>, bool, usize);

fn reference(custody: &Custody, roots: &[NodeId]) -> Vec<Expected> {
    let bodies = custody.bodies();
    let starts = roots
        .iter()
        .map(|root| (root.index(), false))
        .collect::<Vec<_>>();
    let mut places = Vec::<Expected>::new();
    let mut by_id = BTreeMap::new();
    let mut add = |site: Option<&Site>, is_known: bool, length: usize| {
        let position = site.map(|site| (site.location.line.get(), site.location.column.get()));
        let index = match site {
            Some(site) => *by_id.entry((site.id, is_known)).or_insert(places.len()),
            None => places.len(),
        };
        if index == places.len() {
            places.push((position, is_known, length));
        }
        places[index].2 = places[index].2.min(length);
    };

    for ((body, unwinds), before) in distances(bodies, &starts, true) {
        let body = &bodies[body];
        if body.owner != Owner::Local {
            continue;
        }
        if !unwinds {
            for loss in &body.losses {
                add(loss.site.as_ref(), is_known(loss), before);
            }
        }
        for transfer in &body.transfers {
            let start = after(transfer, unwinds);
            if bodies[start.0].owner == Owner::Local {
                continue;
            }
            let behind = distances(bodies, &[start], false);
            for certainty in [true, false] {
                let nearest = behind
                    .iter()
                    .filter(|((body, unwinds), _)| {
                        !unwinds
                            && bodies[*body]
                                .losses
                                .iter()
                                .any(|loss| is_known(loss) == certainty)
                    })
                    .map(|(_, distance)| *distance)
                    .min();
                if let Some(distance) = nearest {
                    add(transfer.site.as_ref(), certainty, before + 1 + distance);
                }
            }
        }
    }
    places.sort_unstable();

    places
}

fn is_known(loss: &Loss) -> bool {
    loss.reason.code() == DiagnosticCode::LostObligation
}

fn after(transfer: &Transfer, unwinds: bool) -> State {
    let unwinds = match transfer.passage {
        Passage::Same => unwinds,
        Passage::Cleanup => true,
        Passage::Thread => false,
    };

    (transfer.callee.index(), unwinds)
}

fn distances(bodies: &[Body], starts: &[State], enters_local: bool) -> BTreeMap<State, usize> {
    let mut known = starts
        .iter()
        .map(|start| (*start, 0))
        .collect::<BTreeMap<_, _>>();
    loop {
        let mut next = known.clone();
        for ((body, unwinds), distance) in &known {
            for transfer in &bodies[*body].transfers {
                let state = after(transfer, *unwinds);
                if enters_local || bodies[state.0].owner != Owner::Local {
                    let shortest = next.entry(state).or_insert(distance + 1);
                    *shortest = (*shortest).min(distance + 1);
                }
            }
        }
        if next == known {
            return known;
        }
        known = next;
    }
}

fn check(custody: &Custody, roots: &[NodeId]) -> Vec<LostValue> {
    let findings = custody.findings(Followed::Duty);
    let mut found = findings
        .iter()
        .map(|lost| {
            let position = lost
                .site
                .as_ref()
                .map(|site| (site.line.get(), site.column.get()));
            let is_known = lost.reason.code() == DiagnosticCode::LostObligation;
            (position, is_known, lost.callers.len() + lost.steps.len())
        })
        .collect::<Vec<_>>();
    found.sort_unstable();
    assert_eq!(found, reference(custody, roots), "{custody:#?}");

    findings
}

fn loss(reason: LossReason, site: Option<Site>) -> Loss {
    Loss {
        reason,
        operation: "drop of crate::Upload".to_owned(),
        site,
        origin: None,
    }
}

fn hand(callee: NodeId, passage: Passage, site: Option<Site>) -> Transfer {
    Transfer {
        callee,
        passage,
        site,
        origin: None,
    }
}

/// Builds a line of functions, each of which hands the value to the next one
fn line(names: &[(&str, Owner)], passages: &[Passage]) -> Vec<LostValue> {
    let mut builder = CustodyBuilder::default();
    let nodes = names
        .iter()
        .map(|(name, owner)| builder.intern((*name).to_owned(), *owner))
        .collect::<Vec<_>>();
    for (index, node) in nodes.iter().enumerate() {
        let row = index as u32 + 1;
        let (transfers, losses) = match passages.get(index) {
            Some(passage) => (
                vec![hand(nodes[index + 1], *passage, Some(site(row, 5)))],
                Vec::new(),
            ),
            None => (
                Vec::new(),
                vec![loss(LossReason::Dropped, Some(site(row, 9)))],
            ),
        };
        builder.describe(*node, transfers, losses).unwrap();
    }
    builder.add_root(nodes[0]);

    check(&builder.finish().unwrap(), &nodes[..1])
}

#[test]
fn a_value_is_only_lost_while_nothing_unwinds() {
    const LOCAL: [(&str, Owner); 3] = [
        ("start", Owner::Local),
        ("middle", Owner::Local),
        ("end", Owner::Local),
    ];
    let cases = [
        ([Passage::Same, Passage::Same], 1),
        // a panic ends the value, and nobody is left to finish it
        ([Passage::Cleanup, Passage::Same], 0),
        ([Passage::Same, Passage::Cleanup], 0),
        // a thread that a destructor starts has a normal end of its own
        ([Passage::Cleanup, Passage::Thread], 1),
        ([Passage::Thread, Passage::Same], 1),
        ([Passage::Thread, Passage::Cleanup], 0),
    ];

    for (passages, expected) in cases {
        let findings = line(&LOCAL, &passages);
        assert_eq!(findings.len(), expected, "{passages:?}");
        if let [lost] = findings.as_slice() {
            assert_eq!(lost.function, "end");
            assert_eq!(lost.callers, ["start", "middle"]);
            assert!(lost.steps.is_empty());
        }
    }
}

#[test]
fn a_loss_in_a_library_points_at_the_last_call_of_the_crate() {
    let findings = line(
        &[
            ("start", Owner::Local),
            ("helper", Owner::Local),
            ("dependency", Owner::Dependency),
            ("library", Owner::StandardLibrary),
        ],
        &[Passage::Same; 3],
    );

    let [lost] = findings.as_slice() else {
        panic!("{findings:?}")
    };
    assert_eq!(lost.function, "helper");
    assert_eq!(lost.site.as_ref().unwrap().line.get(), 2);
    assert_eq!(lost.callers, ["start"]);
    assert_eq!(lost.steps, ["dependency", "library"]);
}

#[test]
fn a_loss_does_not_hide_a_gap_at_the_same_call() {
    let mut builder = CustodyBuilder::default();
    let start = builder.intern("start".to_owned(), Owner::Local);
    let near = builder.intern("near".to_owned(), Owner::Dependency);
    let far = builder.intern("far".to_owned(), Owner::Dependency);
    builder.add_root(start);
    builder
        .describe(
            start,
            vec![hand(near, Passage::Same, Some(site(3, 1)))],
            Vec::new(),
        )
        .unwrap();
    builder
        .describe(
            near,
            vec![hand(far, Passage::Same, None)],
            vec![loss(LossReason::Dropped, None)],
        )
        .unwrap();
    builder
        .describe(
            far,
            Vec::new(),
            vec![loss(LossReason::Unknown(UnknownReason::RawFfi), None)],
        )
        .unwrap();

    let findings = check(&builder.finish().unwrap(), &[start]);
    let found = findings
        .iter()
        .map(|lost| (lost.reason.code(), lost.steps.len()))
        .collect::<Vec<_>>();
    assert_eq!(
        found,
        [
            (DiagnosticCode::LostObligation, 1),
            (DiagnosticCode::UnresolvedCall, 2)
        ]
    );
}

#[test]
fn incomplete_descriptions_are_refused() {
    let mut builder = CustodyBuilder::default();
    let start = builder.intern("start".to_owned(), Owner::Local);
    builder.add_root(start);
    let error = builder.finish().unwrap_err().to_string();
    assert!(error.contains("start"), "{error}");

    let mut builder = CustodyBuilder::default();
    let foreign = builder.intern("library".to_owned(), Owner::StandardLibrary);
    builder.add_root(foreign);
    builder.describe(foreign, Vec::new(), Vec::new()).unwrap();
    assert!(builder.finish().is_err());
}

impl Random {
    fn custody(&mut self) -> (Custody, Vec<NodeId>) {
        let mut builder = CustodyBuilder::default();
        let nodes = (0..self.below(9) + 1)
            .map(|index| {
                let owner = self.pick(&[
                    Owner::Local,
                    Owner::Local,
                    Owner::Dependency,
                    Owner::StandardLibrary,
                ]);
                (builder.intern(format!("body {index}"), owner), owner)
            })
            .collect::<Vec<_>>();
        let mut roots = Vec::new();
        for (node, owner) in &nodes {
            if *owner == Owner::Local && self.below(3) > 0 {
                builder.add_root(*node);
                roots.push(*node);
            }
            let transfers = (0..self.below(4))
                .map(|_| {
                    let (callee, _) = self.pick(&nodes);
                    let passage = self.pick(&[
                        Passage::Same,
                        Passage::Same,
                        Passage::Cleanup,
                        Passage::Thread,
                    ]);
                    hand(callee, passage, self.close_site())
                })
                .collect();
            let losses = (0..self.below(5).saturating_sub(2))
                .map(|_| {
                    let reason = self.pick(&[
                        LossReason::Dropped,
                        LossReason::Escaped(Escape::Leaked),
                        LossReason::Unknown(UnknownReason::FunctionPointer),
                        LossReason::Unknown(UnknownReason::InlineAssembly),
                    ]);
                    loss(reason, self.close_site())
                })
                .collect();
            builder.describe(*node, transfers, losses).unwrap();
        }

        (builder.finish().unwrap(), roots)
    }

    /// Few positions, so that several uses of a generic function share one
    fn close_site(&mut self) -> Option<Site> {
        (self.below(4) > 0).then(|| site(self.below(4) as u32 + 1, self.below(3) as u32 + 1))
    }
}

#[test]
fn generated_owners_agree_with_the_reference() {
    let mut random = Random(103);
    let mut empty = 0;
    let mut guarded = 0;
    let mut distant = 0;
    let mut both = 0;
    for _ in 0..5_000 {
        let (custody, roots) = random.custody();
        let findings = check(&custody, &roots);
        let has_loss = custody.bodies().iter().any(|body| !body.losses.is_empty());
        empty += usize::from(findings.is_empty());
        guarded += usize::from(findings.is_empty() && has_loss && !roots.is_empty());
        distant += usize::from(findings.iter().any(|lost| lost.steps.len() > 2));
        both += usize::from(findings.windows(2).any(|pair| {
            pair[0].site.is_some()
                && pair[0].site == pair[1].site
                && pair[0].reason.code() != pair[1].reason.code()
        }));
    }

    // agreement means little if the generator stops producing these cases
    assert!(
        empty > 100 && guarded > 100 && distant > 100 && both > 100,
        "{empty} {guarded} {distant} {both}"
    );
}
