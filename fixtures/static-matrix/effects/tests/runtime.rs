//! Shows what a run of the broken contracts can and cannot notice

use bl::{Counting, Limits, Run, check, prepare_thread};
use matrix_effects::{Allocating, Fixed, allocating_parameter, generic_fixed, net_tcp, net_udp};
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

#[test]
fn a_parameter_is_dropped_after_its_guard_closed() {
    prepare_thread().unwrap();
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
    prepare_thread().unwrap();
    assert_eq!(generic_fixed(&Fixed(42)), 42);
}
