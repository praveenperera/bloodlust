//! Saved facts and the decisions that a reader can make from them

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

use bloodlust_checker::{
    facts::{
        BodyCounts, BodyFacts, BodyKey, Closure, FactsBuild, FactsError, FactsReport, Gap,
        GapReason, Place, PlaceFact,
        compare::{
            Bound, BuildField, Cause, Change, Differences, GapChange, Metric, Side, compare,
        },
        selection::{Fact, Outcome, Selection, SelectionError},
        suggest::{Clause, ConfirmationError, Omission, Proposal, Unavailable, suggest},
    },
    graph::{SourceLocation, Unknown, UnknownDimension, UnknownReason},
    policy::{
        AllocationLimits, AllocationPolicy, Conditions, Contract, Profile, RunId, Service, Target,
        TargetKind,
    },
    quantities::{Count, Counts, Position, Quantities},
    report::{
        Assumption, BuildIdentity, CallerOperation, CheckScope, DriverReport, Inferred,
        RULES_VERSION, RootReport,
    },
};
use serde_json::{from_str, from_value, json, to_string, to_value};

const CLOCK: PlaceFact = PlaceFact::Service {
    service: Service::Clock,
};
const HEAP: PlaceFact = PlaceFact::Allocation {};
const COPY: PlaceFact = PlaceFact::Copy {};
const WAIT: PlaceFact = PlaceFact::Wait {};
const VARY: PlaceFact = PlaceFact::Variation {};
const MISSING: PlaceFact = missing(UnknownDimension::Waiting);

const fn missing(dimension: UnknownDimension) -> PlaceFact {
    PlaceFact::Unknown {
        unknown: Unknown {
            dimension,
            reason: UnknownReason::OpaqueDependency,
        },
    }
}

fn build() -> FactsBuild {
    FactsBuild {
        package: "example".parse().unwrap(),
        target: Target {
            kind: TargetKind::Lib,
            name: "example".parse().unwrap(),
        },
        compiler_commit: "a".repeat(40).parse().unwrap(),
        host: "x86_64-unknown-linux-gnu".parse().unwrap(),
        features: Default::default(),
        profile: Profile::Dev,
        rules_version: RULES_VERSION,
    }
}

fn make(
    build: FactsBuild,
    bodies: Vec<BodyFacts>,
    gaps: Vec<Gap>,
) -> Result<FactsReport, FactsError> {
    FactsReport::new(
        RunId::try_from("test".to_owned()).unwrap(),
        build,
        bodies,
        gaps,
        BTreeSet::new(),
    )
}

fn report(bodies: Vec<BodyFacts>) -> FactsReport {
    make(build(), bodies, vec![]).unwrap()
}

fn finite(maximum: u64) -> Count {
    Count::Finite { maximum }
}

fn position() -> Position {
    Position {
        function: "f".into(),
        site: None,
    }
}

fn unknown() -> Count {
    Count::Unknown {
        reason: UnknownReason::HandedOver,
        at: position(),
    }
}

fn repeated() -> Count {
    Count::Repeated {
        recursive: false,
        cycle: vec![position()],
    }
}

fn place(fact: PlaceFact) -> Place {
    Place {
        fact,
        operation: "op".into(),
        rule: None,
        source: None,
        through: vec![],
    }
}

fn body(name: &str, facts: &[PlaceFact], runs: &[usize]) -> BodyFacts {
    BodyFacts {
        key: BodyKey {
            path: format!("crate::{name}").parse().unwrap(),
            closures: vec![],
            arguments: vec![],
        },
        source: None,
        scope: CheckScope::Concrete {},
        inferred: Inferred::default(),
        counts: BodyCounts {
            allocations: finite(0),
            copies: finite(0),
        },
        places: facts.iter().copied().map(place).collect(),
        runs: runs.iter().copied().collect(),
    }
}

// enumerate every simple path, including different routes to the same vertex
fn follow(bodies: &[BodyFacts], index: usize, path: &mut Vec<usize>, result: &mut Inferred) {
    if path.contains(&index) {
        return;
    }
    path.push(index);
    for p in &bodies[index].places {
        match p.fact {
            PlaceFact::Service { service } => {
                result.effects.insert(service);
            }
            PlaceFact::Allocation {} => result.may_allocate = true,
            PlaceFact::Wait {} => result.may_wait = true,
            PlaceFact::Variation {} => result.may_vary = true,
            PlaceFact::Unknown { unknown } => {
                result.unknowns.insert(unknown);
            }
            PlaceFact::Copy {} => {}
        }
    }
    for &next in &bodies[index].runs {
        follow(bodies, next, path, result);
    }
    path.pop();
}

fn inferred(mut bodies: Vec<BodyFacts>) -> Vec<BodyFacts> {
    for index in 0..bodies.len() {
        let mut summary = Inferred::default();
        follow(&bodies, index, &mut vec![], &mut summary);
        bodies[index].inferred = summary;
    }
    bodies
}

#[test]
fn all_three_body_graphs_agree_with_every_path_and_reject_a_flipped_fact() {
    for mask in 0..512 {
        let mut bodies = vec![
            body("a", &[CLOCK, MISSING], &[]),
            body("b", &[WAIT, HEAP], &[]),
            body("c", &[VARY], &[]),
        ];
        for (i, entry) in bodies.iter_mut().enumerate() {
            entry
                .runs
                .extend((0..3).filter(|j| mask & (1 << (3 * i + j)) != 0));
        }
        let bodies = inferred(bodies);
        assert_eq!(report(bodies.clone()).bodies(), bodies);
        for i in 0..3 {
            let mut broken = bodies.clone();
            broken[i].inferred.may_wait ^= true;
            assert_eq!(
                make(build(), broken, vec![]),
                Err(FactsError::Summary(bodies[i].key.path.clone(), WAIT))
            );
        }
    }
}

#[test]
fn a_cycle_and_a_generic_boundary_cannot_supply_missing_places() {
    let mut a = body("a<T>", &[], &[1]);
    a.scope = CheckScope::Generic {
        through_caller: BTreeSet::from([CallerOperation::Drop("T".into())]),
    };
    a.counts = BodyCounts {
        allocations: unknown(),
        copies: unknown(),
    };
    let b = body("b", &[], &[0]);
    for fact in [CLOCK, WAIT, VARY, HEAP, MISSING] {
        let mut entries = vec![a.clone(), b.clone()];
        entries[1].places.push(place(fact));
        let mut valid = inferred(entries.clone());
        assert_eq!(report(valid.clone()).bodies(), valid);
        valid[1].places.clear();
        for broken in [entries, valid] {
            assert_eq!(
                make(build(), broken, vec![]),
                Err(FactsError::Summary(a.key.path.clone(), fact))
            );
        }
    }
}

#[test]
fn positive_bounds_need_places_but_control_flow_can_skip_a_graph_edge() {
    for fact in [COPY, HEAP] {
        for count in [finite(2), repeated(), Count::Overflow {}] {
            let mut a = body("a", &[], &[1]);
            if fact == COPY {
                a.counts.copies = count;
            } else {
                a.counts.allocations = count;
            }
            let entries = inferred(vec![a.clone(), body("b", &[fact], &[0])]);
            assert_eq!(report(entries.clone()).bodies(), entries);
            assert_eq!(
                make(build(), vec![a.clone(), body("b", &[], &[0])], vec![]),
                Err(FactsError::Count(a.key.path, fact))
            );
        }
    }
    let mut bad = body("a", &[COPY], &[]);
    bad.counts.copies = Count::Repeated {
        recursive: true,
        cycle: vec![],
    };
    assert_eq!(
        make(build(), vec![bad.clone()], vec![]),
        Err(FactsError::Count(bad.key.path, COPY))
    );
}

#[test]
fn wire_input_cannot_bypass_checks() {
    let entries = inferred(vec![body("a", &[CLOCK], &[1]), body("b", &[], &[])]);
    let valid = report(entries);
    let wire = to_value(&valid).unwrap();
    assert_eq!(from_value::<FactsReport>(wire.clone()).unwrap(), valid);
    for (pointer, value) in [
        ("/schema", json!(2)),
        ("/bodies/0/runs", json!([2])),
        ("/bodies/1/key/path", json!("crate::a")),
        ("/bodies/0/key/path", json!("crate::z")),
        ("/bodies/1/inferred/effects", json!(["clock"])),
        ("/bodies/0/places", json!([])),
        ("/bodies/0/inferred/effects", json!([])),
        ("/bodies/0/counts/copies/maximum", json!(1)),
    ] {
        let mut broken = wire.clone();
        *broken.pointer_mut(pointer).unwrap() = value;
        assert!(from_value::<FactsReport>(broken).is_err(), "{pointer}");
    }
    for pointer in [
        "",
        "/build",
        "/bodies/0",
        "/bodies/0/scope",
        "/bodies/0/places/0/fact",
        "/bodies/0/counts/copies",
    ] {
        let mut broken = wire.clone();
        broken.pointer_mut(pointer).unwrap()["extra"] = json!(1);
        assert!(from_value::<FactsReport>(broken).is_err(), "{pointer}");
    }
    let duplicate = to_string(&valid)
        .unwrap()
        .replace("\"schema\":1", "\"schema\":1,\"schema\":1");
    assert!(from_str::<FactsReport>(&duplicate).is_err());
}

fn location(line: u32) -> SourceLocation {
    SourceLocation {
        file: "lib.rs".into(),
        line: line.try_into().unwrap(),
        column: 1.try_into().unwrap(),
    }
}

#[test]
fn place_changes_are_shared_through_cycles_in_both_directions() {
    let entries = vec![
        body("a", &[], &[1]),
        body("b", &[], &[0, 2]),
        body("c", &[], &[]),
    ];
    let before = report(entries.clone());
    let mut changed = entries;
    let facts = [CLOCK, HEAP, WAIT, VARY, MISSING];
    changed[2].places.extend(facts.map(place));
    for entry in &mut changed {
        entry.counts.allocations = finite(1);
    }
    let after = report(inferred(changed));
    let leaf = &after.bodies()[2].key;
    for (left, right, side) in [
        (&before, &after, Side::After),
        (&after, &before, Side::Before),
    ] {
        let differences = compare(left, right).unwrap().changes;
        assert_eq!(differences.len(), facts.len());
        for (i, fact) in facts.into_iter().enumerate() {
            let mut expected = vec![if side == Side::After {
                Change::Added(fact)
            } else {
                Change::Lost(fact)
            }];
            if fact == HEAP {
                let (a, b) = if side == Side::After { (0, 1) } else { (1, 0) };
                expected.push(Change::Bound(
                    Metric::Allocations,
                    Bound::Finite(a),
                    Bound::Finite(b),
                ));
            }
            assert_eq!(
                differences[&Cause::Place(side, leaf, i)],
                after
                    .bodies()
                    .iter()
                    .map(|b| (&b.key, expected.clone()))
                    .collect()
            );
        }
    }
}

#[test]
fn a_changed_edge_explains_a_fact_across_renumbering_and_moved_lines() {
    let mut old = inferred(vec![
        body("b", &[], &[1]),
        body("c", &[], &[]),
        body("d", &[CLOCK], &[]),
    ]);
    old[2].places[0].source = Some(location(1));
    let before = report(old.clone());
    old[2].places[0].source = Some(location(90));
    old[0].source = Some(location(3));
    assert_eq!(
        compare(&before, &report(old)).unwrap().changes,
        BTreeMap::new()
    );
    let after = report(inferred(vec![
        body("a", &[], &[]),
        body("b", &[], &[2]),
        body("c", &[], &[3]),
        body("d", &[CLOCK], &[]),
    ]));
    let [a, b, c, d] = std::array::from_fn(|i| &after.bodies()[i].key);
    assert_eq!(
        compare(&before, &after).unwrap().changes,
        BTreeMap::from([
            (Cause::Body(a), BTreeMap::from([(a, vec![Change::New])])),
            (
                Cause::Edge(Side::After, c, d),
                BTreeMap::from([
                    (b, vec![Change::Added(CLOCK)]),
                    (c, vec![Change::Added(CLOCK)])
                ])
            ),
        ])
    );
    assert_eq!(
        compare(&after, &before).unwrap().changes,
        BTreeMap::from([
            (Cause::Body(a), BTreeMap::from([(a, vec![Change::Gone])])),
            (
                Cause::Edge(Side::Before, c, d),
                BTreeMap::from([
                    (b, vec![Change::Lost(CLOCK)]),
                    (c, vec![Change::Lost(CLOCK)])
                ])
            ),
        ])
    );
}

#[test]
fn counts_compare_as_limits_and_keep_unknown_distinct() {
    let mut a = body("a", &[COPY], &[]);
    a.counts.copies = finite(1);
    let key = &a.key;
    let baseline = report(vec![a.clone()]);
    for (count, expected) in [
        (finite(2), Bound::Finite(2)),
        (repeated(), Bound::Repeated),
        (unknown(), Bound::Unknown),
        (Count::Overflow {}, Bound::Overflow),
    ] {
        assert!(Bound::Finite(1) < expected);
        let mut changed = a.clone();
        changed.counts.copies = count;
        assert_eq!(
            compare(&baseline, &report(vec![changed])).unwrap().changes,
            BTreeMap::from([(
                Cause::CountOnly(key, Metric::Copies),
                BTreeMap::from([(
                    key,
                    vec![Change::Bound(Metric::Copies, Bound::Finite(1), expected)]
                )])
            )])
        );
    }
    assert_eq!(Bound::Repeated.partial_cmp(&Bound::Unknown), None);
    let mut more = a.clone();
    more.places.push(place(COPY));
    more.counts.copies = finite(2);
    assert_eq!(
        compare(&baseline, &report(vec![more])).unwrap().changes,
        BTreeMap::from([(
            Cause::Place(Side::After, key, 1),
            BTreeMap::from([(
                key,
                vec![Change::Bound(
                    Metric::Copies,
                    Bound::Finite(1),
                    Bound::Finite(2)
                )]
            )])
        )])
    );
    a.counts.copies = unknown();
    let first = report(vec![a.clone()]);
    a.counts.copies = Count::Unknown {
        reason: UnknownReason::RawFfi,
        at: Position {
            function: "other".into(),
            site: Some(location(2)),
        },
    };
    assert_eq!(
        compare(&first, &report(vec![a])).unwrap().changes,
        BTreeMap::new()
    );
}

#[test]
fn a_gap_retains_its_reason_and_a_different_build_needs_a_new_judgment() {
    let before = report(vec![body("a", &[], &[])]);
    let key = &before.bodies()[0].key;
    let gap = Gap {
        key: Some(key.clone()),
        name: "a".into(),
        source: None,
        reason: GapReason::Async,
    };
    let after = make(build(), vec![], vec![gap]).unwrap();
    assert_eq!(
        compare(&before, &after).unwrap().changes,
        BTreeMap::from([(
            Cause::Body(key),
            BTreeMap::from([(key, vec![Change::Gap(GapReason::Async)])])
        )])
    );
    let mut other = build();
    other.package = "other".parse().unwrap();
    other.target.kind = TargetKind::Bin;
    other.compiler_commit = "b".repeat(40).parse().unwrap();
    other.features = vec!["extra".parse().unwrap()].try_into().unwrap();
    other.host = "aarch64-apple-darwin".parse().unwrap();
    other.profile = Profile::Release;
    other.rules_version += 1;
    let other = make(other, vec![], vec![]).unwrap();
    assert_eq!(
        compare(&before, &other).unwrap_err().fields(),
        &BTreeSet::from([
            BuildField::Package,
            BuildField::Target,
            BuildField::Compiler,
            BuildField::Host,
            BuildField::Features,
            BuildField::Profile,
            BuildField::Rules,
        ])
    );
}

fn select<'a>(base: &'a FactsReport, facts: &[&str]) -> Result<Selection<'a>, SelectionError> {
    Selection::parse(
        &json!({"schema":1, "keep":[{"function":"crate::a", "facts":facts}]}).to_string(),
        base,
    )
}

#[test]
fn selection_refuses_unknown_and_duplicate_promises_before_comparison() {
    let mut a = body("a", &[MISSING], &[]);
    a.counts.copies = unknown();
    let base = report(inferred(vec![a]));
    assert!(matches!(
        select(&base, &["copies"]),
        Err(SelectionError::Unknown(_, Fact::Copies))
    ));
    assert!(matches!(
        select(&base, &["waiting"]),
        Err(SelectionError::Unknown(_, Fact::Waiting))
    ));
    assert!(matches!(
        select(&base, &["services", "services"]),
        Err(SelectionError::DuplicateFact(_, Fact::Services))
    ));
    assert!(matches!(
        select(&base, &[]),
        Err(SelectionError::EmptyFacts(_))
    ));
    let input = r#"{"schema":1,"keep":[{"function":"crate::a","facts":["services","variation"]}]}"#;
    let selection = Selection::parse(input, &base).unwrap();
    assert_eq!(
        selection.check(&base).unwrap().functions,
        BTreeMap::from([(&base.bodies()[0].key.path, Outcome::Kept)])
    );
    for bad in [
        input.replace("schema\":1", "schema\":2"),
        input.replace("schema\":1", "schema\":1,\"schema\":1"),
        input.replace("keep", "extra\":1,\"keep"),
        input.replace("facts", "extra\":1,\"facts"),
        input.replace("services", "typo"),
        input.replace("crate::a", "crate::absent"),
        input.replace("crate::a", "a"),
        input.replace(
            "}]}",
            r#"},{"function":"crate::a","facts":["allocation"]}]}"#,
        ),
        r#"{"schema":1,"keep":[]}"#.into(),
    ] {
        assert!(Selection::parse(&bad, &base).is_err(), "{bad}");
    }
}

#[test]
fn each_selected_loss_names_its_place_and_unselected_changes_stay_advice() {
    let base = report(vec![body("a", &[], &[1]), body("b", &[], &[])]);
    let a = &base.bodies()[0].key;
    let b = &base.bodies()[1].key;
    for (name, fact, change) in [
        ("services", CLOCK, Change::Added(CLOCK)),
        ("allocation", HEAP, Change::Added(HEAP)),
        ("waiting", WAIT, Change::Added(WAIT)),
        ("waiting", MISSING, Change::Added(MISSING)),
        ("variation", VARY, Change::Added(VARY)),
        (
            "copies",
            COPY,
            Change::Bound(Metric::Copies, Bound::Finite(0), Bound::Finite(1)),
        ),
    ] {
        let mut entries = base.bodies().to_vec();
        entries[1].places.push(place(fact));
        if fact == COPY {
            for entry in &mut entries {
                entry.counts.copies = finite(1);
            }
        }
        let current = report(inferred(entries));
        let judgment = select(&base, &[name]).unwrap().check(&current).unwrap();
        let cause = Cause::Place(Side::After, b, 0);
        assert_eq!(
            judgment.functions,
            BTreeMap::from([(
                &a.path,
                Outcome::Lost(BTreeMap::from([(cause, vec![change.clone()])]))
            )])
        );
        assert_eq!(
            judgment.advice,
            BTreeMap::from([(cause, BTreeMap::from([(b, vec![change])]))])
        );
        let unrelated = select(&base, &[if fact == CLOCK { "waiting" } else { "services" }])
            .unwrap()
            .check(&current)
            .unwrap();
        assert_eq!(unrelated.functions[&a.path], Outcome::Kept);
        assert_eq!(unrelated.advice, compare(&base, &current).unwrap().changes);
    }
}

#[test]
fn a_higher_or_unknown_count_fails_but_a_lower_one_passes() {
    let mut a = body("a", &[HEAP], &[]);
    a.counts.allocations = finite(3);
    let base = report(inferred(vec![a.clone()]));
    let selected = select(&base, &["allocation-bound"]).unwrap();
    for (limit, expected) in [
        (finite(4), Bound::Finite(4)),
        (unknown(), Bound::Unknown),
        (repeated(), Bound::Repeated),
    ] {
        a.counts.allocations = limit;
        let current = report(inferred(vec![a.clone()]));
        let review = selected.check(&current).unwrap();
        assert_eq!(
            review.functions[&a.key.path],
            Outcome::Lost(BTreeMap::from([(
                Cause::CountOnly(&a.key, Metric::Allocations),
                vec![Change::Bound(
                    Metric::Allocations,
                    Bound::Finite(3),
                    expected
                )]
            )]))
        );
    }
    a.counts.allocations = finite(1);
    let current = report(inferred(vec![a.clone()]));
    assert_eq!(
        selected.check(&current).unwrap().functions[&a.key.path],
        Outcome::Kept
    );
    let mut different = build();
    different.profile = Profile::Release;
    assert_eq!(
        selected
            .check(&make(different, vec![], vec![]).unwrap())
            .unwrap_err()
            .fields(),
        &BTreeSet::from([BuildField::Profile])
    );
}

#[test]
fn only_definitions_are_selected_and_a_rename_is_never_automatic() {
    let mut instance = body("a", &[], &[]);
    instance.key.arguments.push("i32".into());
    let base = report(vec![
        body("a", &[], &[]),
        instance.clone(),
        body("b", &[], &[]),
    ]);
    let selected = select(&base, &["services"]).unwrap();
    let key = &base.bodies()[0].key;
    let current = report(inferred(vec![
        instance,
        body("b", &[], &[]),
        body("c", &[], &[]),
        body("d", &[WAIT], &[]),
    ]));
    assert_eq!(
        selected.check(&current).unwrap().functions[&key.path],
        Outcome::Gone {
            key,
            candidates: vec![&current.bodies()[2].key.path]
        }
    );
    let gap = Gap {
        key: Some(key.clone()),
        name: "a".into(),
        source: None,
        reason: GapReason::ExpansionCap,
    };
    let current = make(build(), vec![], vec![gap]).unwrap();
    assert_eq!(
        selected.check(&current).unwrap().functions[&key.path],
        Outcome::Lost(BTreeMap::from([(
            Cause::Body(key),
            vec![Change::Gap(GapReason::ExpansionCap)]
        )]))
    );
}

fn proposal(report: &FactsReport) -> Proposal<'_> {
    suggest(report).next().unwrap().unwrap()
}

#[test]
fn source_contracts_use_one_budget_and_only_functions_as_written() {
    let a = body("a", &[], &[]);
    let mut closure = a.clone();
    closure.key.closures.push(Closure {
        constants: vec![0],
        number: 0,
    });
    let mut instance = a.clone();
    instance.key.arguments.push("u8".into());
    let mut b = body(
        "b",
        &[
            HEAP,
            COPY,
            WAIT,
            VARY,
            CLOCK,
            PlaceFact::Service {
                service: Service::Fs,
            },
        ],
        &[],
    );
    b.counts = BodyCounts {
        allocations: finite(3),
        copies: finite(2),
    };
    let mut c = body("c", &[COPY], &[]);
    c.counts.copies = finite(1);
    let report = report(inferred(vec![a, instance, closure, b, c]));
    let suggestions: Vec<_> = suggest(&report).collect::<Result<_, _>>().unwrap();
    assert_eq!(suggestions.len(), 3);
    let a = &suggestions[0];
    assert_eq!(a.path().as_str(), "crate::a");
    assert_eq!(
        a.attribute(),
        "#[bloodlust::contract(effects(), no_alloc(static), no_copy, no_block, deterministic)]"
    );
    assert_eq!(a.omitted(), &BTreeMap::new());
    assert_eq!(a.conditional(), &BTreeSet::new());
    let b = &suggestions[1];
    assert_eq!(
        b.attribute(),
        "#[bloodlust::contract(effects(fs, clock), budget(allocations = 3, copies = 2))]"
    );
    assert_eq!(
        b.contract(),
        &Contract {
            conditions: Conditions::None,
            effects: [Service::Fs, Service::Clock].into_iter().collect(),
            allocation: AllocationPolicy::Limited(AllocationLimits::new(Some(3), None).unwrap()),
            copies: Some(2),
            no_block: false,
            deterministic: false,
            no_panic: None,
            stack: None,
            steps: false,
        }
    );
    assert_eq!(
        b.omitted(),
        &BTreeMap::from([
            (Clause::NoBlock, Omission::Possible),
            (Clause::Deterministic, Omission::Possible)
        ])
    );
    assert_eq!(
        suggestions[2].attribute(),
        "#[bloodlust::contract(effects(), no_alloc(static), budget(copies = 1), no_block, deterministic)]"
    );
}

#[test]
fn unknowns_remove_only_supported_dimensions_unless_services_are_missing() {
    for dimension in [UnknownDimension::All, UnknownDimension::Effects] {
        let base = report(inferred(vec![body("a", &[missing(dimension)], &[])]));
        assert_eq!(
            suggest(&base).next().unwrap().unwrap_err(),
            Unavailable {
                path: &base.bodies()[0].key.path,
                reason: Unknown {
                    dimension,
                    reason: UnknownReason::OpaqueDependency
                },
            }
        );
    }
    for (dimension, clause, expected) in [
        (
            UnknownDimension::Waiting,
            Clause::NoBlock,
            "effects(), no_alloc(static), no_copy, deterministic",
        ),
        (
            UnknownDimension::Variation,
            Clause::Deterministic,
            "effects(), no_alloc(static), no_copy, no_block",
        ),
        (
            UnknownDimension::Allocation,
            Clause::Allocation,
            "effects(), no_copy, no_block, deterministic",
        ),
    ] {
        let base = report(inferred(vec![body("a", &[missing(dimension)], &[])]));
        let p = proposal(&base);
        assert_eq!(p.attribute(), format!("#[bloodlust::contract({expected})]"));
        assert_eq!(
            p.omitted(),
            &BTreeMap::from([(
                clause,
                Omission::Unknown(Unknown {
                    dimension,
                    reason: UnknownReason::OpaqueDependency
                })
            )])
        );
    }
    for (count, why) in [
        (repeated(), Omission::Repeated),
        (Count::Overflow {}, Omission::Overflow),
        (unknown(), Omission::MissingCount(UnknownReason::HandedOver)),
    ] {
        let mut a = body("a", &[HEAP, COPY], &[]);
        a.counts = BodyCounts {
            allocations: count.clone(),
            copies: count,
        };
        let base = report(inferred(vec![a]));
        let p = proposal(&base);
        assert_eq!(
            p.attribute(),
            "#[bloodlust::contract(effects(), no_block, deterministic)]"
        );
        assert_eq!(
            p.omitted(),
            &BTreeMap::from([(Clause::Allocation, why), (Clause::Copies, why)])
        );
    }
}

#[test]
fn caller_work_marks_only_existing_static_clauses_and_a_new_exclusion_is_a_loss() {
    let mut a = body("a", &[WAIT], &[]);
    let base = report(inferred(vec![a.clone()]));
    a.scope = CheckScope::Generic {
        through_caller: BTreeSet::from([CallerOperation::Call("T::work".into())]),
    };
    a.counts = BodyCounts {
        allocations: unknown(),
        copies: unknown(),
    };
    let updated = report(inferred(vec![a]));
    let p = proposal(&updated);
    assert_eq!(
        p.attribute(),
        "#[bloodlust::contract(effects(), no_alloc(static), deterministic)]"
    );
    assert_eq!(
        p.conditional(),
        &BTreeSet::from([Clause::Effects, Clause::Allocation, Clause::Deterministic])
    );
    let key = &base.bodies()[0].key;
    assert_eq!(
        select(&base, &["services"])
            .unwrap()
            .check(&updated)
            .unwrap()
            .functions[&key.path],
        Outcome::Lost(BTreeMap::from([(
            Cause::Body(key),
            vec![Change::Scope(
                &base.bodies()[0].scope,
                &updated.bodies()[0].scope
            )]
        )]))
    );
}

fn checked(build: FactsBuild, roots: Vec<RootReport>) -> DriverReport {
    DriverReport::new(
        BuildIdentity {
            run_id: "checked".parse().unwrap(),
            package: build.package,
            target: build.target,
            compiler_commit: build.compiler_commit,
            host: build.host,
            features: build.features,
            profile: build.profile,
        },
        roots,
        BTreeSet::new(),
        Default::default(),
        None,
    )
    .unwrap()
}

fn root(p: &Proposal<'_>, allocations: Count, copies: Count) -> RootReport {
    RootReport::new(
        p.path().clone(),
        p.contract().clone(),
        Inferred::default(),
        BTreeMap::new(),
        vec![],
        None,
        Default::default(),
    )
    .unwrap()
    .with_bounds(Quantities::Checked {
        prefixes: Box::new(Counts {
            allocations,
            copies,
            relocations: finite(0),
        }),
        returns: None,
        steps: None,
        operations: vec![],
    })
    .unwrap()
}

#[test]
fn confirmation_requires_a_matching_passing_check_and_numeric_budget_evidence() {
    let mut a = body("a", &[HEAP], &[]);
    a.counts.allocations = finite(2);
    let base = report(inferred(vec![a]));
    let p = || proposal(&base);
    let pass = root(&p(), finite(2), finite(0));
    let confirmed = p().confirm(&checked(build(), vec![pass.clone()])).unwrap();
    assert_eq!(
        confirmed.proposal().attribute(),
        "#[bloodlust::contract(effects(), no_copy, budget(allocations = 2), no_block, deterministic)]"
    );
    assert_eq!(confirmed.run().as_str(), "checked");
    assert_eq!(
        p().confirm(&checked(build(), vec![])).unwrap_err(),
        ConfirmationError::Missing
    );
    let mut other = build();
    other.profile = Profile::Release;
    assert!(matches!(
        p().confirm(&checked(other, vec![pass.clone()])),
        Err(ConfirmationError::Build(_))
    ));
    let other = report(vec![body("a", &[], &[])]);
    let different = root(&proposal(&other), finite(0), finite(0));
    assert_eq!(
        p().confirm(&checked(build(), vec![different])).unwrap_err(),
        ConfirmationError::Mismatch
    );
    assert_eq!(
        p().confirm(&checked(build(), vec![pass.with_caller(BTreeSet::new())]))
            .unwrap_err(),
        ConfirmationError::Mismatch
    );
    let failed = root(&p(), finite(2), unknown());
    assert_eq!(
        p().confirm(&checked(build(), vec![failed])).unwrap_err(),
        ConfirmationError::Failed
    );
    for count in [unknown(), finite(3)] {
        let over = root(&p(), count, finite(0));
        assert_eq!(
            p().confirm(&checked(build(), vec![over])).unwrap_err(),
            ConfirmationError::Budget
        );
    }
}

#[test]
fn gaps_match_instances_by_key_and_unkeyed_bodies_by_name() {
    let mut instance = body("f", &[], &[]);
    instance.key.closures = vec![Closure {
        constants: vec![],
        number: 2,
    }];
    instance.key.arguments = vec!["u8".into()];
    let key = &instance.key;
    let reason = GapReason::ExpansionCap;
    let gap = Gap {
        name: "f".into(),
        key: Some(key.clone()),
        source: None,
        reason,
    };
    assert!(matches!(
        make(build(), vec![instance.clone()], vec![gap.clone()]),
        Err(FactsError::Order(_))
    ));
    assert!(matches!(
        make(build(), vec![], vec![gap.clone(), gap.clone()]),
        Err(FactsError::Order(_))
    ));
    let empty = report(vec![]);
    let analyzed = report(vec![instance.clone()]);
    let unknown = make(build(), vec![], vec![gap.clone()]).unwrap();
    for (a, b, expected) in [
        (&analyzed, &unknown, Change::Gap(reason)),
        (&unknown, &analyzed, Change::Resolved(reason)),
        (
            &empty,
            &unknown,
            Change::GapChanged(GapChange::Added(reason)),
        ),
        (
            &unknown,
            &empty,
            Change::GapChanged(GapChange::Removed(reason)),
        ),
    ] {
        assert_eq!(
            compare(a, b).unwrap().changes,
            BTreeMap::from([(Cause::Body(key), BTreeMap::from([(key, vec![expected])]))])
        );
    }
    let unkeyed = make(build(), vec![], vec![Gap { key: None, ..gap }]).unwrap();
    assert!(
        compare(&empty, &unkeyed)
            .unwrap()
            .changes
            .contains_key(&Cause::UnkeyedGap("f", GapChange::Added(reason)))
    );
    assert!(
        compare(&unkeyed, &empty)
            .unwrap()
            .changes
            .contains_key(&Cause::UnkeyedGap("f", GapChange::Removed(reason)))
    );
}

#[test]
fn kept_services_still_show_changes_in_assumptions_and_gaps() {
    let key = body("fresh", &[], &[]).key;
    let gap = Gap {
        key: Some(key.clone()),
        name: "fresh".into(),
        source: None,
        reason: GapReason::ExpansionCap,
    };
    let with = |gaps, assumption| {
        FactsReport::new(
            "test".parse().unwrap(),
            build(),
            vec![body("a", &[], &[])],
            gaps,
            BTreeSet::from([Assumption::PanicMachinery, assumption]),
        )
        .unwrap()
    };
    let before = with(vec![], Assumption::PureAssembly);
    let after = with(vec![gap], Assumption::ProcessTermination);
    for (a, b, removed, added, gap_change) in [
        (
            &before,
            &after,
            Assumption::PureAssembly,
            Assumption::ProcessTermination,
            GapChange::Added(GapReason::ExpansionCap),
        ),
        (
            &after,
            &before,
            Assumption::ProcessTermination,
            Assumption::PureAssembly,
            GapChange::Removed(GapReason::ExpansionCap),
        ),
    ] {
        let assumptions = BTreeMap::from([(removed, Side::Before), (added, Side::After)]);
        let gaps = BTreeMap::from([(
            Cause::Body(&key),
            BTreeMap::from([(&key, vec![Change::GapChanged(gap_change)])]),
        )]);
        let diff = compare(a, b).unwrap();
        assert_eq!(diff.assumptions, assumptions);
        assert_eq!(diff.changes, gaps);
        let review = select(a, &["services"]).unwrap().check(b).unwrap();
        assert_eq!(
            review.functions,
            BTreeMap::from([(&a.bodies()[0].key.path, Outcome::Kept)])
        );
        assert_eq!(review.assumptions, assumptions);
        assert_eq!(review.advice, gaps);
        assert_eq!(
            suggest(b)
                .map(|p| p.unwrap().path().clone())
                .collect::<Vec<_>>(),
            [a.bodies()[0].key.path.clone()]
        );
    }
}

#[test]
fn losing_a_finite_overflow_bound_is_a_loss_for_either_count() {
    let with = |count: Count| {
        let mut a = body("a", &[HEAP, COPY], &[]);
        a.counts = BodyCounts {
            allocations: count.clone(),
            copies: count,
        };
        report(inferred(vec![a]))
    };
    let overflow = with(Count::Overflow {});
    let looped = with(repeated());
    let missing = with(unknown());
    let key = &overflow.bodies()[0].key;
    for (name, metric) in [
        ("copies", Metric::Copies),
        ("allocation-bound", Metric::Allocations),
    ] {
        for (old, new, before, after) in [
            (&overflow, &looped, Bound::Overflow, Bound::Repeated),
            (&overflow, &missing, Bound::Overflow, Bound::Unknown),
            (&looped, &missing, Bound::Repeated, Bound::Unknown),
        ] {
            let review = select(old, &[name]).unwrap().check(new).unwrap();
            assert_eq!(
                review.functions[&key.path],
                Outcome::Lost(BTreeMap::from([(
                    Cause::CountOnly(key, metric),
                    vec![Change::Bound(metric, before, after)]
                )]))
            );
        }
        let reverse = select(&looped, &[name]).unwrap().check(&overflow).unwrap();
        assert_eq!(reverse.functions[&key.path], Outcome::Kept);
        assert_eq!(reverse.advice, compare(&looped, &overflow).unwrap().changes);
    }
    assert!(Bound::Finite(u64::MAX) < Bound::Overflow);
    assert!(Bound::Overflow < Bound::Repeated);
    for bound in [Bound::Overflow, Bound::Repeated] {
        assert_eq!(bound.partial_cmp(&Bound::Unknown), None);
        assert_eq!(Bound::Unknown.partial_cmp(&bound), None);
    }
}

#[test]
fn assembly_can_hide_copies_with_only_wait_and_variation_unknowns() {
    let before = report(vec![body("a", &[], &[1]), body("b", &[], &[])]);
    let reason = UnknownReason::InlineAssembly;
    let assembly = |dimension| PlaceFact::Unknown {
        unknown: Unknown { reason, dimension },
    };
    let wait = assembly(UnknownDimension::Waiting);
    let vary = assembly(UnknownDimension::Variation);
    let mut entries = vec![body("a", &[], &[1]), body("b", &[wait, vary], &[])];
    for entry in &mut entries {
        entry.counts.copies = Count::Unknown {
            reason,
            at: position(),
        };
    }
    let after = report(inferred(entries));
    let key = &after.bodies()[1].key;
    let cause = Cause::Place(Side::After, key, 0);
    let hidden = Change::Bound(Metric::Copies, Bound::Finite(0), Bound::Unknown);
    let affected = |changes: Vec<Change<'static>>| {
        after
            .bodies()
            .iter()
            .map(|b| (&b.key, changes.clone()))
            .collect::<BTreeMap<_, _>>()
    };
    assert_eq!(
        compare(&before, &after).unwrap().changes,
        BTreeMap::from([
            (cause, affected(vec![Change::Added(wait), hidden.clone()])),
            (
                Cause::Place(Side::After, key, 1),
                affected(vec![Change::Added(vary)])
            ),
        ])
    );
    let review = select(&before, &["copies"]).unwrap().check(&after).unwrap();
    assert_eq!(
        review.functions[&before.bodies()[0].key.path],
        Outcome::Lost(BTreeMap::from([(cause, vec![hidden])]))
    );
}

#[test]
fn an_unknown_count_follows_its_reason_and_site_across_dimensions() {
    let before = report(vec![body("a", &[], &[])]);
    for dimension in [
        UnknownDimension::Effects,
        UnknownDimension::Allocation,
        UnknownDimension::Waiting,
        UnknownDimension::Variation,
        UnknownDimension::All,
    ] {
        let reason = UnknownReason::RawFfi;
        let fact = PlaceFact::Unknown {
            unknown: Unknown { reason, dimension },
        };
        let mut a = body("a", &[COPY, MISSING, fact, fact], &[]);
        a.places[2].source = Some(location(1));
        a.places[3].source = Some(location(9));
        a.counts.copies = Count::Unknown {
            reason,
            at: Position {
                function: "a".into(),
                site: Some(location(9)),
            },
        };
        let after = report(inferred(vec![a]));
        let key = &after.bodies()[0].key;
        let review = select(&before, &["copies"]).unwrap().check(&after).unwrap();
        let mut expected = BTreeMap::from([(
            Cause::Place(Side::After, key, 3),
            vec![Change::Bound(
                Metric::Copies,
                Bound::Finite(0),
                Bound::Unknown,
            )],
        )]);
        if dimension == UnknownDimension::All {
            expected.insert(Cause::Place(Side::After, key, 2), vec![Change::Added(fact)]);
        }
        assert_eq!(review.functions[&key.path], Outcome::Lost(expected));
    }
}

#[test]
fn one_loop_in_a_helper_has_one_cause_for_all_callers() {
    let make = |count: Count| {
        let mut entries = vec![
            body("a", &[], &[3]),
            body("b", &[], &[3]),
            body("c", &[], &[3]),
            body("helper", &[COPY], &[]),
        ];
        for entry in &mut entries {
            entry.counts.copies = count.clone();
        }
        report(entries)
    };
    let before = make(finite(1));
    let after = make(repeated());
    let cause = Cause::CountOnly(&after.bodies()[3].key, Metric::Copies);
    let change = Change::Bound(Metric::Copies, Bound::Finite(1), Bound::Repeated);
    assert_eq!(
        compare(&before, &after).unwrap().changes,
        BTreeMap::from([(
            cause,
            after
                .bodies()
                .iter()
                .map(|b| (&b.key, vec![change.clone()]))
                .collect()
        )])
    );
    let review = select(&before, &["copies"]).unwrap().check(&after).unwrap();
    assert_eq!(
        review.functions[&before.bodies()[0].key.path],
        Outcome::Lost(BTreeMap::from([(cause, vec![change])]))
    );
}

#[test]
fn count_causes_follow_cycle_exits_then_choose_the_first_key_in_a_closed_cycle() {
    // a and b call each other and reach a closed cycle through z. The representative
    // of that cycle is m even though z is visited first from the callers
    let make = |amount, extra| {
        let mut entries = vec![
            body("a", &[], &[1]),
            body("b", &[], &[0, 3]),
            body("m", &[HEAP], &[3]),
            body("z", &[], &[2]),
        ];
        for entry in &mut entries {
            entry.counts.allocations = finite(amount);
        }
        if extra {
            entries.insert(0, body("A", &[], &[]));
            for body in &mut entries {
                body.runs = body.runs.iter().map(|i| i + 1).collect();
            }
        }
        report(inferred(entries))
    };
    let before = make(1, false);
    let after = make(2, true);
    let extra = &after.bodies()[0].key;
    let cause = Cause::CountOnly(&before.bodies()[2].key, Metric::Allocations);
    for (a, b, old, new, change) in [
        (&before, &after, 1, 2, Change::New),
        (&after, &before, 2, 1, Change::Gone),
    ] {
        let count = Change::Bound(Metric::Allocations, Bound::Finite(old), Bound::Finite(new));
        assert_eq!(
            compare(a, b).unwrap().changes,
            BTreeMap::from([
                (Cause::Body(extra), BTreeMap::from([(extra, vec![change])])),
                (
                    cause,
                    before
                        .bodies()
                        .iter()
                        .map(|b| (&b.key, vec![count.clone()]))
                        .collect()
                )
            ])
        );
    }
}

// keep the graphs small enough to calculate distances between every pair
const N: usize = 6;
const FACTS: [PlaceFact; 6] = [
    CLOCK,
    HEAP,
    WAIT,
    VARY,
    MISSING,
    missing(UnknownDimension::All),
];

fn distances(bodies: &[BodyFacts], edge: impl Fn(usize, usize) -> bool) -> [[usize; N]; N] {
    let mut d = [[N; N]; N];
    for (i, body) in bodies.iter().enumerate() {
        for &j in &body.runs {
            if edge(i, j) {
                d[i][j] = 1;
            }
        }
        d[i][i] = 0;
    }
    for via in 0..bodies.len() {
        for i in 0..bodies.len() {
            for j in 0..bodies.len() {
                d[i][j] = d[i][j].min(d[i][via] + d[via][j]);
            }
        }
    }
    d
}

fn reachable_places(bodies: &[BodyFacts]) -> Vec<BTreeSet<PlaceFact>> {
    let d = distances(bodies, |_, _| true);
    (0..bodies.len())
        .map(|i| {
            bodies
                .iter()
                .enumerate()
                .filter(|(j, _)| d[i][*j] < N)
                .flat_map(|(_, body)| body.places.iter().map(|p| p.fact))
                .collect()
        })
        .collect()
}

struct Sample {
    report: FactsReport,
    // positions of the opaque calls supplied by this generator, before comparison
    opaque: Vec<Range<usize>>,
}

fn generated(next: &mut impl FnMut(u64) -> u64) -> Sample {
    let names: Vec<_> = ["a", "b", "c", "d", "e", "f"]
        .into_iter()
        .filter(|_| next(6) != 0)
        .collect();
    let mut opaque = Vec::new();
    let mut entries: Vec<_> = names
        .iter()
        .map(|name| {
            let mut facts: Vec<_> = [CLOCK, HEAP, WAIT, VARY]
                .into_iter()
                .filter(|_| next(5) == 0)
                .collect();
            let start = facts.len();
            facts.extend(
                [MISSING, missing(UnknownDimension::All)]
                    .into_iter()
                    .filter(|_| next(5) == 0),
            );
            opaque.push(start..facts.len());
            if next(5) == 0 {
                facts.push(COPY);
            }
            let runs: Vec<_> = (0..names.len()).filter(|_| next(3) == 0).collect();
            body(name, &facts, &runs)
        })
        .collect();
    let places = reachable_places(&entries);
    for (entry, reachable) in entries.iter_mut().zip(places) {
        let mut count = |fact| match next(6) {
            0 => Count::Unknown {
                reason: UnknownReason::OpaqueDependency,
                at: position(),
            },
            _ if !reachable.contains(&fact) => finite(0),
            1 => repeated(),
            2 => Count::Overflow {},
            n => finite(n - 3),
        };
        entry.counts = BodyCounts {
            allocations: count(HEAP),
            copies: count(COPY),
        };
    }
    Sample {
        report: report(inferred(entries)),
        opaque,
    }
}

// the side with an unknown supplies its evidence even when there is no ordering
fn severity(bound: Bound) -> u128 {
    match bound {
        Bound::Finite(n) => u128::from(n),
        Bound::Overflow => u128::MAX - 2,
        Bound::Repeated => u128::MAX - 1,
        Bound::Unknown => u128::MAX,
    }
}

#[derive(Clone, Copy)]
enum Evidence {
    Static(PlaceFact),
    Operation(Metric),
    Missing(Metric),
}

impl Evidence {
    fn supports(self, fact: PlaceFact, opaque: bool) -> bool {
        match self {
            Self::Static(expected) => fact == expected,
            Self::Operation(Metric::Copies) => fact == COPY,
            Self::Operation(Metric::Allocations) => fact == HEAP,
            Self::Missing(_) => opaque,
        }
    }

    fn value(self, body: &BodyFacts, places: &BTreeSet<PlaceFact>) -> Bound {
        match self {
            Self::Static(fact) => Bound::Finite(u64::from(places.contains(&fact))),
            Self::Operation(Metric::Copies) | Self::Missing(Metric::Copies) => {
                (&body.counts.copies).into()
            }
            Self::Operation(Metric::Allocations) | Self::Missing(Metric::Allocations) => {
                (&body.counts.allocations).into()
            }
        }
    }

    fn relevant(self, value: Bound) -> bool {
        match self {
            Self::Missing(_) => value == Bound::Unknown,
            _ => value != Bound::Finite(0),
        }
    }
}

fn reference<'a>(before: &'a Sample, after: &'a Sample) -> Differences<'a> {
    let mut result = Differences::new();
    for (side, here, there) in [(Side::After, after, before), (Side::Before, before, after)] {
        let bodies = here.report.bodies();
        let other = there.report.bodies();
        let places = reachable_places(bodies);
        let prior = reachable_places(other);
        let peers: Vec<_> = bodies
            .iter()
            .map(|b| other.iter().position(|p| p.key == b.key))
            .collect();
        let shared = |i: usize, j: usize| match (peers[i], peers[j]) {
            (Some(a), Some(b)) => other[a].runs.contains(&b),
            _ => false,
        };
        for (i, entry) in bodies.iter().enumerate() {
            if peers[i].is_none() {
                let change = if side == Side::After {
                    Change::New
                } else {
                    Change::Gone
                };
                result
                    .entry(Cause::Body(&entry.key))
                    .or_default()
                    .insert(&entry.key, vec![change]);
            }
        }
        let metrics = [Metric::Allocations, Metric::Copies];
        for kind in FACTS
            .map(Evidence::Static)
            .into_iter()
            .chain(metrics.map(Evidence::Operation))
            .chain(metrics.map(Evidence::Missing))
        {
            let value = |i: usize| kind.value(&bodies[i], &places[i]);
            let affected: Vec<_> = (0..bodies.len())
                .filter(|&i| {
                    peers[i].is_some_and(|j| {
                        let v = value(i);
                        severity(v) > severity(kind.value(&other[j], &prior[j]))
                            && (v == Bound::Unknown) == matches!(kind, Evidence::Missing(_))
                    })
                })
                .collect();
            if affected.is_empty() {
                continue;
            }
            let d = distances(bodies, |i, j| {
                shared(i, j) && affected.contains(&i) && affected.contains(&j)
            });
            for &i in &affected {
                let j = peers[i].unwrap();
                let counterpart = kind.value(&other[j], &prior[j]);
                let change = match kind {
                    Evidence::Static(fact) if side == Side::After => Change::Added(fact),
                    Evidence::Static(fact) => Change::Lost(fact),
                    Evidence::Operation(m) | Evidence::Missing(m) if side == Side::After => {
                        Change::Bound(m, counterpart, value(i))
                    }
                    Evidence::Operation(m) | Evidence::Missing(m) => {
                        Change::Bound(m, value(i), counterpart)
                    }
                };
                // independent search from each body, in increasing distance and key order
                let mut path: Vec<_> = affected.iter().copied().filter(|&k| d[i][k] < N).collect();
                path.sort_by_key(|&k| (d[i][k], &bodies[k].key));
                let visible = path.iter().find_map(|&k| {
                    let body = &bodies[k];
                    let peer = &other[peers[k].unwrap()];
                    let place = body.places.iter().enumerate().position(|(index, p)| {
                        kind.supports(p.fact, here.opaque[k].contains(&index))
                            && !peer.places.contains(p)
                    });
                    if let Some(index) = place {
                        return Some(Cause::Place(side, &body.key, index));
                    }
                    body.runs
                        .iter()
                        .find(|&&n| !shared(k, n) && kind.relevant(value(n)))
                        .map(|&n| Cause::Edge(side, &body.key, &bodies[n].key))
                });
                let cause = visible.unwrap_or_else(|| {
                    // terminal bodies can return from every other body they reach
                    let key = path
                        .iter()
                        .filter(|&&k| path.iter().all(|&n| d[k][n] == N || d[n][k] < N))
                        .map(|&k| &bodies[k].key)
                        .min()
                        .unwrap();
                    match kind {
                        Evidence::Operation(m) | Evidence::Missing(m) => Cause::CountOnly(key, m),
                        Evidence::Static(_) => panic!("missing cause for {change:?}"),
                    }
                });
                result
                    .entry(cause)
                    .or_default()
                    .entry(&bodies[i].key)
                    .or_default()
                    .push(change);
            }
        }
    }
    result
}

#[test]
fn generated_fact_and_count_causes_match_all_pairs_search() {
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = |n| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for round in 0..1024 {
        let before = generated(&mut next);
        let after = generated(&mut next);
        let expected = reference(&before, &after);
        assert_eq!(
            compare(&before.report, &after.report).unwrap().changes,
            expected,
            "pair {round}"
        );
    }
}

fn assembly(line: u32, dimension: UnknownDimension) -> Place {
    Place {
        operation: "inline assembly".into(),
        source: Some(location(line)),
        ..place(PlaceFact::Unknown {
            unknown: Unknown {
                reason: UnknownReason::InlineAssembly,
                dimension,
            },
        })
    }
}

fn pure_block(line: u32) -> [Place; 2] {
    [UnknownDimension::Waiting, UnknownDimension::Variation].map(|d| assembly(line, d))
}

fn hidden_by(function: &str, line: u32) -> Count {
    Count::Unknown {
        reason: UnknownReason::InlineAssembly,
        at: Position {
            function: function.into(),
            site: Some(location(line)),
        },
    }
}

#[test]
fn harmless_assembly_in_the_caller_does_not_hide_the_witness_in_the_helper() {
    for (opaque, caller_line, helper_line) in [(true, 28, 23), (false, 17, 12)] {
        let before = report(vec![body("a", &[], &[1]), body("helper", &[], &[])]);
        let mut entries = before.bodies().to_vec();
        entries[0].places.extend(pure_block(caller_line));
        if opaque {
            entries[1]
                .places
                .push(assembly(helper_line, UnknownDimension::All));
        } else {
            entries[1].places.extend(pure_block(helper_line));
        }
        for entry in &mut entries {
            entry.counts.copies = hidden_by("sample::helper", helper_line);
            if opaque {
                entry.counts.allocations = hidden_by("sample::helper", helper_line);
            }
        }
        let after = report(inferred(entries));
        let caller = &after.bodies()[0];
        let helper = &after.bodies()[1];
        let cause = Cause::Place(Side::After, &helper.key, 0);
        let mut losses = Vec::new();
        if opaque {
            losses.push(Change::Added(helper.places[0].fact));
            losses.push(Change::Bound(
                Metric::Allocations,
                Bound::Finite(0),
                Bound::Unknown,
            ));
        }
        losses.push(Change::Bound(
            Metric::Copies,
            Bound::Finite(0),
            Bound::Unknown,
        ));
        let review = select(&before, &["copies", "allocation-bound"])
            .unwrap()
            .check(&after)
            .unwrap();
        assert_eq!(
            review.functions[&caller.key.path],
            Outcome::Lost(BTreeMap::from([(cause, losses.clone())]))
        );
        let mut helper_changes = losses.clone();
        if !opaque {
            helper_changes.insert(0, Change::Added(helper.places[0].fact));
        }
        assert_eq!(
            compare(&before, &after).unwrap().changes[&cause],
            BTreeMap::from([(&caller.key, losses), (&helper.key, helper_changes)])
        );
    }
}

#[test]
fn a_duplicate_inserted_before_an_existing_operation_is_the_witness() {
    let mut a = body("a", &[], &[]);
    a.places.extend(pure_block(6));
    let before = report(inferred(vec![a.clone()]));
    a.places.splice(0..0, pure_block(5));
    a.counts.copies = hidden_by("sample::a", 5);
    let after = report(inferred(vec![a]));
    let key = &after.bodies()[0].key;
    assert_eq!(
        compare(&before, &after).unwrap().changes,
        BTreeMap::from([(
            Cause::Place(Side::After, key, 0),
            BTreeMap::from([(
                key,
                vec![Change::Bound(
                    Metric::Copies,
                    Bound::Finite(0),
                    Bound::Unknown
                )]
            )])
        )])
    );
}

#[test]
fn a_known_operation_can_start_hiding_copies_even_if_its_location_moved() {
    let make = |line, count| {
        let mut a = body("a", &[], &[]);
        a.places.extend(pure_block(line));
        a.counts.copies = count;
        report(inferred(vec![a]))
    };
    let before = make(6, finite(0));
    let key = &before.bodies()[0].key;
    for line in [6, 90] {
        let after = make(line, hidden_by("sample::a", line));
        assert_eq!(
            compare(&before, &make(line, finite(0))).unwrap().changes,
            BTreeMap::new()
        );
        for (left, right, side, old, new) in [
            (
                &before,
                &after,
                Side::After,
                Bound::Finite(0),
                Bound::Unknown,
            ),
            (
                &after,
                &before,
                Side::Before,
                Bound::Unknown,
                Bound::Finite(0),
            ),
        ] {
            assert_eq!(
                compare(left, right).unwrap().changes,
                BTreeMap::from([(
                    Cause::Place(side, key, 0),
                    BTreeMap::from([(key, vec![Change::Bound(Metric::Copies, old, new)])])
                )])
            );
        }
    }
}

#[test]
fn only_a_hidden_position_uses_the_first_new_place_with_the_same_reason() {
    let before = report(vec![body("a", &[], &[])]);
    let key = &before.bodies()[0].key;
    let external = SourceLocation {
        file: "dependency.rs".into(),
        ..location(3)
    };
    for (site, cause) in [
        (None, Cause::Place(Side::After, key, 0)),
        (Some(external), Cause::Place(Side::After, key, 0)),
        (Some(location(3)), Cause::CountOnly(key, Metric::Copies)),
    ] {
        let mut a = body("a", &[], &[]);
        a.places.extend(pure_block(5));
        a.counts.copies = Count::Unknown {
            reason: UnknownReason::InlineAssembly,
            at: Position {
                function: "generated".into(),
                site,
            },
        };
        let after = report(inferred(vec![a]));
        let review = select(&before, &["copies"]).unwrap().check(&after).unwrap();
        assert_eq!(
            review.functions[&key.path],
            Outcome::Lost(BTreeMap::from([(
                cause,
                vec![Change::Bound(
                    Metric::Copies,
                    Bound::Finite(0),
                    Bound::Unknown
                )]
            )]))
        );
    }
}

#[test]
fn a_witness_in_a_function_without_an_entry_belongs_to_the_call() {
    let mut other = body("b", &[], &[]);
    other.places.extend(pure_block(3));
    other.counts.copies = hidden_by("sample::b", 3);
    let before = report(inferred(vec![body("a", &[], &[]), other.clone()]));
    let key = &before.bodies()[0].key;
    for (through, cause) in [
        ("sample::raw", Cause::Place(Side::After, key, 0)),
        ("sample::other", Cause::CountOnly(key, Metric::Copies)),
    ] {
        let mut a = body("a", &[], &[]);
        a.places.extend(pure_block(5));
        for place in &mut a.places {
            place.through = vec!["sample::middle".into(), through.into()];
        }
        a.counts.copies = hidden_by("sample::raw", 9);
        let after = report(inferred(vec![a, other.clone()]));
        let review = select(&before, &["copies"]).unwrap().check(&after).unwrap();
        let Outcome::Lost(lost) = &review.functions[&key.path] else {
            panic!("{:?}", review.functions)
        };
        assert_eq!(lost.keys().copied().collect::<Vec<_>>(), [cause]);
    }
}

#[test]
fn generated_losses_name_the_inserted_block_on_every_path() {
    // use all graphs on three bodies, including those where the two helpers
    // reach each other. Record the cause when inserting the operation
    for mask in 0..512 {
        let mut entries = vec![
            body("a", &[], &[]),
            body("b", &[], &[]),
            body("c", &[], &[]),
        ];
        for (i, entry) in entries.iter_mut().enumerate() {
            entry
                .runs
                .extend((0..3).filter(|j| mask & (1 << (3 * i + j)) != 0));
            entry.places.extend(pure_block(10 + i as u32));
        }
        let before = report(inferred(entries.clone()));
        let paths = distances(&entries, |_, _| true);
        let mut expected = Differences::new();
        for (helper, metric) in [(1, Metric::Allocations), (2, Metric::Copies)] {
            let key = &before.bodies()[helper].key;
            let index = if mask & (1 << helper) == 0 { 0 } else { 2 };
            let line = 20 + helper as u32;
            entries[helper]
                .places
                .splice(index..index, pure_block(line));
            let cause = Cause::Place(Side::After, key, index);
            for (i, entry) in entries.iter_mut().enumerate() {
                if paths[i][helper] == N {
                    continue;
                }
                let count = hidden_by(key.path.as_str(), line);
                match metric {
                    Metric::Allocations => entry.counts.allocations = count,
                    Metric::Copies => entry.counts.copies = count,
                }
                expected.entry(cause).or_default().insert(
                    &before.bodies()[i].key,
                    vec![Change::Bound(metric, Bound::Finite(0), Bound::Unknown)],
                );
            }
        }
        for (i, entry) in entries.iter_mut().enumerate() {
            entry.places.extend(pure_block(30 + i as u32));
        }
        let after = report(inferred(entries));
        assert_eq!(
            compare(&before, &after).unwrap().changes,
            expected,
            "graph {mask}"
        );
    }
}

#[test]
fn a_count_witness_can_pass_through_an_unchanged_helper() {
    let mut entries = vec![
        body("a", &[], &[1]),
        body("b", &[], &[2]),
        body("c", &[], &[]),
    ];
    entries[2].places.extend(pure_block(7));
    entries[2].counts.copies = hidden_by("sample::c", 7);
    entries[1].counts.copies = hidden_by("sample::c", 7);
    let before = report(inferred(entries.clone()));
    entries[0].counts.copies = hidden_by("sample::c", 7);
    let after = report(inferred(entries));
    let a = &after.bodies()[0].key;
    let c = &after.bodies()[2].key;
    assert_eq!(
        compare(&before, &after).unwrap().changes,
        BTreeMap::from([(
            Cause::Place(Side::After, c, 0),
            BTreeMap::from([(
                a,
                vec![Change::Bound(
                    Metric::Copies,
                    Bound::Finite(0),
                    Bound::Unknown
                )]
            )])
        )])
    );
}
