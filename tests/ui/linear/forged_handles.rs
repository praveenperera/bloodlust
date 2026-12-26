//! Neither handle can be built outside the library, even from the fields of a real one

mod support;

#[cfg(feature = "broken")]
use bloodlust::linear::{Closed, Open, Outcome};
use support::encode;

fn main() {}

fn forge_receipt() {
    let _ = encode(|open| {
        #[cfg(not(feature = "broken"))]
        return open.finish();
        #[cfg(feature = "broken")]
        Closed {
            outcome: Outcome::Finished(Ok(0)),
            ..open.finish() //~ fields `outcome` and `_brand` of struct `Closed` are private
        }
    });
}

fn forge_open() {
    let _ = encode(|open| {
        #[cfg(feature = "broken")]
        let open = Open {
            ..open //~ fields `resource` and `brand` of struct `Open` are private
        };
        open.finish()
    });
}
