//! Saved facts and the decisions that a reader can make from them

use std::collections::BTreeSet;

use bloodlust_checker::{
    facts::{
        BodyCounts, BodyFacts, BodyKey, FactsBuild, FactsError, FactsReport, Gap, Place, PlaceFact,
    },
    graph::{Unknown, UnknownDimension, UnknownReason},
    policy::{Profile, RunId, Service, Target, TargetKind},
    quantities::{Count, Position},
    report::{CallerOperation, CheckScope, Inferred},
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
        rules_version: 1,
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
