use bloodlust::contract;
use std::{
    panic,
    sync::atomic::{AtomicU32, Ordering},
};

#[contract(requires(n != 0), ensures(|r| r == 1))]
fn guarded(n: u8) -> u8 {
    n
}

#[track_caller]
#[contract(requires(n > 0))]
fn tracked(n: u8) -> u8 {
    n
}

fn main() {
    static LINE: AtomicU32 = AtomicU32::new(0);
    panic::set_hook(Box::new(|info| {
        LINE.store(info.location().unwrap().line(), Ordering::Relaxed);
    }));
    let pre = line!() + 1;
    assert!(panic::catch_unwind(|| guarded(0)).is_err());
    assert_eq!(LINE.load(Ordering::Relaxed), pre);
    let post = line!() + 1;
    assert!(panic::catch_unwind(|| guarded(2)).is_err());
    assert_eq!(LINE.load(Ordering::Relaxed), post);
    let caller = line!() + 1;
    assert!(panic::catch_unwind(|| tracked(0)).is_err());
    assert_eq!(LINE.load(Ordering::Relaxed), caller);
}
