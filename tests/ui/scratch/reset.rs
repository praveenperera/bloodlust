//! A reset needs every live collection to release its borrow first

use bloodlust::Scratch;
use std::mem::MaybeUninit;

fn main() {
    let mut bytes = [MaybeUninit::uninit(); 4];
    let mut scratch = Scratch::new(&mut bytes);
    let value = scratch.try_box(7_u8).unwrap();
    #[cfg(not(feature = "broken"))]
    drop(value);
    scratch.reset(); //~ error[E0502]: cannot borrow `scratch` as mutable
    #[cfg(feature = "broken")]
    drop(value);
}
