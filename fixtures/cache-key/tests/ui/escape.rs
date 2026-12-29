//! Only the lifetime of the scratch space differs between these clients

use std::mem::MaybeUninit;

use bloodlust::Scratch;
use cache_key::{Request, cache_key};

const REQUEST: Request<'_> = Request {
    host: "example.org",
    target: "/",
};

fn main() {
    bloodlust::prepare_counting().unwrap();
    let mut buffer = [MaybeUninit::uninit(); 1024];
    #[cfg(not(feature = "broken"))]
    let space = Scratch::new(&mut buffer);
    let key = {
        #[cfg(feature = "broken")]
        let space = Scratch::new(&mut buffer);
        cache_key(&space, REQUEST).unwrap() //~ `space` does not live long enough
    };
    assert_eq!(key.as_bytes(), b"example.org/");
}
