//! No field or view gives the owner or an outcome away

mod support;

use support::encode;

fn main() {}

fn take_owner() {
    let _ = encode(|open| {
        #[cfg(feature = "broken")]
        let _owner = open.resource; //~ field `resource` of struct `Open` is private
        open.finish()
    });
}

fn take_outcome() {
    let _ = encode(|open| {
        let closed = open.finish();
        #[cfg(feature = "broken")]
        let _outcome = closed.outcome; //~ field `outcome` of struct `Closed` is private
        closed
    });
}

fn finish_through_view() {
    let _ = encode(|mut open| {
        #[cfg(not(feature = "broken"))]
        let _ = open.view().write(b"frame");
        #[cfg(feature = "broken")]
        let _ = open.view().finish(); //~ no method named `finish` found for struct `support::Sink<'_>`
        open.finish()
    });
}
