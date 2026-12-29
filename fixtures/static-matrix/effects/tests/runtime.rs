//! Shows what a run of the broken contracts can and cannot notice

use bl::{Counting, Limits, Run, check, prepare_counting};
use matrix_effects::{
    Allocating, Fixed, allocating_parameter, generic_fixed, guarded_sum, net_tcp, net_udp,
};
use mimalloc::MiMalloc;
use std::panic::catch_unwind;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

#[test]
fn a_parameter_is_dropped_after_its_guard_closed() {
    prepare_counting().unwrap();
    let run = check(Limits::NONE, || allocating_parameter(Allocating)).unwrap();
    // the call itself returned, only the enclosing measurement sees the destructor
    let Run::Exceeded { usage, .. } = run else {
        panic!("the destructor allocates, got {run:?}");
    };
    assert_eq!((usage.requests(), usage.bytes()), (1, 8));
}

#[test]
fn untaken_branches_run_without_a_network() {
    assert!(net_tcp(false).is_none());
    assert!(net_udp(false).is_none());
}

#[test]
fn the_fixed_clock_never_moves() {
    prepare_counting().unwrap();
    assert_eq!(generic_fixed(&Fixed(42)), 42);
}

#[test]
fn caught_overflow_exceeds_the_zero_budget() {
    prepare_counting().unwrap();
    assert_eq!(guarded_sum(1, 2).unwrap(), 3);
    let panic = catch_unwind(|| guarded_sum(u32::MAX, 1)).unwrap_err();
    let message = panic.downcast_ref::<String>().unwrap();
    assert!(
        message.contains("contract budget exceeded in `matrix_effects::guarded_sum`"),
        "{message}"
    );
    assert!(message.contains("of 0 allowed requests"), "{message}");
}
