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

static LINE: AtomicU32 = AtomicU32::new(0);

macro_rules! probe {
    ($name:ident, $(#[$attr:meta])*) => {
        mod $name {
            use super::*;
            pub const HERE: u32 = line!();
            $(#[$attr])*
            pub fn body(n: usize) -> u32 {
                let values = [Some(panic::Location::caller().line()), None];
                values[n].unwrap()
            }
        }
    };
}

probe!(plain,);
probe!(pre_only, #[contract(requires(n < 3))]);
probe!(post_only, #[contract(ensures(|r| r > 0))]);
probe!(both, #[contract(requires(n < 3), ensures(|r| r > 0))]);

macro_rules! check_body {
    ($name:ident) => {{
        assert_eq!($name::body(0), $name::HERE);
        for n in [1, 2] {
            LINE.store(0, Ordering::Relaxed);
            assert!(panic::catch_unwind(|| $name::body(n)).is_err());
            assert_eq!(LINE.load(Ordering::Relaxed), $name::HERE);
        }
    }};
}

const CONTRACT: u32 = line!() + 1;
#[contract(requires(n > 0))]
fn entry(n: u8) -> u32 {
    panic::Location::caller().line()
}

fn main() {
    panic::set_hook(Box::new(|info| {
        LINE.store(info.location().unwrap().line(), Ordering::Relaxed);
    }));
    assert!(panic::catch_unwind(|| entry(0)).is_err());
    assert_eq!(LINE.load(Ordering::Relaxed), CONTRACT);
    assert_eq!(entry(1), CONTRACT + 2);
    check_body!(plain);
    check_body!(pre_only);
    check_body!(post_only);
    check_body!(both);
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
