//! A collection can leave a block only if the allocator stays alive

use bloodlust::Scratch;
use std::mem::MaybeUninit;

fn main() {
    let mut bytes = [MaybeUninit::uninit(); 4];
    #[cfg(not(feature = "broken"))]
    let scratch = Scratch::new(&mut bytes);
    let escaped = {
        #[cfg(feature = "broken")]
        let scratch = Scratch::new(&mut bytes);
        scratch.try_collect([7_u8]).unwrap() //~ error[E0597]: `scratch` does not live long enough
    };
    assert_eq!(escaped[0], 7);
}
