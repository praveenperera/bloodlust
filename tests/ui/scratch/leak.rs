//! A leaked reference still depends on its scope

use bloodlust::Scratch;
use std::mem::MaybeUninit;

fn main() {
    let mut bytes = [MaybeUninit::uninit(); 4];
    let scratch = Scratch::new(&mut bytes);
    let outer = scratch.scope().unwrap();
    let view = Box::leak(outer.try_box(7_u8).unwrap());
    #[cfg(not(feature = "broken"))]
    assert_eq!(*view, 7);
    drop(outer); //~ error[E0505]: cannot move out of `outer` because it is borrowed
    #[cfg(feature = "broken")]
    assert_eq!(*view, 7);
}
