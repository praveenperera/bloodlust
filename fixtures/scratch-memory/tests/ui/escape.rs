//! Only the lifetime of the workspace differs between these clients

use scratch_memory::lowercase;

fn main() {
    #[cfg(not(feature = "broken"))]
    let mut space = [0; 4];
    let word = {
        #[cfg(feature = "broken")]
        let mut space = [0; 4];
        lowercase(&mut space, b"RuSt").unwrap().0 //~ `space` does not live long enough
    };
    assert_eq!(word, b"rust");
}
