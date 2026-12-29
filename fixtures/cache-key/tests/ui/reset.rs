//! Only the last use of the batch differs between these clients

use std::mem::MaybeUninit;

use bloodlust::Scratch;
use cache_key::{Request, batch_keys};

const REQUEST: Request<'_> = Request {
    host: "example.org",
    target: "/",
};

fn main() {
    bloodlust::prepare_counting().unwrap();
    let mut buffer = [MaybeUninit::uninit(); 1024];
    let mut space = Scratch::new(&mut buffer);
    let keys = batch_keys(&space, &[REQUEST]).unwrap();
    #[cfg(not(feature = "broken"))]
    drop(keys);
    space.reset(); //~ cannot borrow `space` as mutable because it is also borrowed as immutable
    #[cfg(feature = "broken")]
    drop(keys);
}
