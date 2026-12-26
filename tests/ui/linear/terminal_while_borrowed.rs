//! The handle cannot be consumed while its view is in use

mod support;

use bloodlust::linear::Abort;
use support::encode;

fn main() {}

fn finish_while_borrowed() {
    let _ = encode(|mut open| {
        let mut sink = open.view();
        #[cfg(not(feature = "broken"))]
        let _ = sink.write(b"frame");
        let closed = open.finish(); //~ cannot move out of `open` because it is borrowed
        #[cfg(feature = "broken")]
        let _ = sink.write(b"frame");
        closed
    });
}

fn abort_while_borrowed() {
    let _ = encode(|mut open| {
        let mut sink = open.view();
        #[cfg(not(feature = "broken"))]
        let _ = sink.write(b"frame");
        let closed = open.abort(Abort::Cancelled); //~ cannot move out of `open` because it is borrowed
        #[cfg(feature = "broken")]
        let _ = sink.write(b"frame");
        closed
    });
}
