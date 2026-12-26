//! A live descendant prevents its outer scope from returning the storage

use bloodlust::Scratch;
use std::mem::MaybeUninit;

fn main() {
    let mut bytes = [MaybeUninit::uninit(); 4];
    let root = Scratch::new(&mut bytes);
    let outer = root.scope().unwrap();
    let inner = outer.scope().unwrap();
    #[cfg(not(feature = "broken"))]
    drop(inner);
    drop(outer); //~ error[E0505]: cannot move out of `outer` because it is borrowed
    #[cfg(feature = "broken")]
    assert_eq!(*inner.try_box(7_u8).unwrap(), 7);
}
