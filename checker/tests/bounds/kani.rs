//! Verify production arithmetic and component transitions with opaque evidence

#[path = "../../src/bounds/algebra.rs"]
mod algebra;

use algebra::{Component, Internal, Value};

type Count = Value<(), ()>;

#[kani::proof]
fn arithmetic() {
    let a: u64 = kani::any();
    let b: u64 = kani::any();
    let sum = u128::from(a) + u128::from(b);
    let result = Count::Finite(a).add(Count::Finite(b));
    match result {
        Count::Finite(n) => assert_eq!(u128::from(n), sum),
        Count::Overflow => {
            assert!(sum > u128::from(u64::MAX));
        }
        _ => panic!("two finite operands"),
    }
    let peak = Count::Finite(a).choice(Count::Finite(b));
    assert_eq!(peak, Count::Finite(if a > b { a } else { b }));
}

fn any_count() -> Count {
    match kani::any::<u8>() {
        0 => Count::Overflow,
        1 => Count::Repeated(()),
        2 => Count::Unknown(()),
        _ => Count::Finite(kani::any()),
    }
}

fn internal(arity: u8) -> Internal<()> {
    let mut children = Internal::None;
    if arity > 0 {
        children = children.include(());
    }
    if arity > 1 {
        children = children.include(());
    }
    children
}

#[kani::proof]
fn unknown_absorbs() {
    let a = any_count();
    let b = any_count();
    let missing = matches!(a, Count::Unknown(_)) || matches!(b, Count::Unknown(_));
    let sum = a.clone().add(b.clone());
    let peak = a.clone().choice(b.clone());
    let result = Component::new()
        .include(a, internal(kani::any()))
        .include(b, internal(kani::any()))
        .finish(|()| ());
    assert_eq!(matches!(sum, Count::Unknown(_)), missing);
    assert_eq!(matches!(peak, Count::Unknown(_)), missing);
    assert_eq!(matches!(result, Count::Unknown(_)), missing);
}

#[kani::proof]
fn component_closure() {
    // an arbitrary finite prior maximum, with or without a pending growth witness
    let previous: u64 = kani::any();
    let pending: bool = kani::any();
    let context: u64 = kani::any();
    let arity: u8 = kani::any();
    kani::assume(arity <= 2);
    let result = Component::new()
        .include(
            Count::Finite(previous),
            internal(if pending { 2 } else { 0 }),
        )
        .include(Count::Finite(context), internal(arity))
        .finish(|()| ());
    let peak = previous.max(context);
    let rhs = u128::from(context) + u128::from(arity) * u128::from(peak);
    let can_grow = (pending && peak > 0) || rhs > u128::from(peak);
    if can_grow {
        assert_eq!(result, Count::Repeated(()));
    } else {
        assert_eq!(result, Count::Finite(peak));
    }
}

#[kani::proof]
fn normal_charge() {
    let proven = any_count();
    let limit: u64 = kani::any();
    let actual = proven.clone().guarded(limit);
    match proven {
        Count::Finite(n) => assert_eq!(actual, Count::Finite(if n < limit { n } else { limit })),
        Count::Overflow | Count::Repeated(()) => assert_eq!(actual, Count::Finite(limit)),
        Count::Unknown(()) => assert_eq!(actual, Count::Unknown(())),
    }
}
