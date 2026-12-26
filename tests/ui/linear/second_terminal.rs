//! A terminal operation consumes the handle

mod support;

use bloodlust::linear::Abort;
use support::encode;

fn main() {}

fn finish_twice() {
    let _ = encode(|open| {
        #[cfg(feature = "broken")]
        let _first = open.finish();
        open.finish() //~ use of moved value: `open`
    });
}

fn abort_after_finish() {
    let _ = encode(|open| {
        #[cfg(feature = "broken")]
        let _first = open.finish();
        open.abort(Abort::Cancelled) //~ use of moved value: `open`
    });
}

fn finish_after_abort() {
    let _ = encode(|open| {
        #[cfg(feature = "broken")]
        let _first = open.abort(Abort::Cancelled);
        open.finish() //~ use of moved value: `open`
    });
}

fn write_after_finish() {
    let _ = encode(|mut open| {
        #[cfg(not(feature = "broken"))]
        let _ = open.view().write(b"frame");
        let closed = open.finish();
        #[cfg(feature = "broken")]
        let _ = open.view().write(b"frame"); //~ borrow of moved value: `open`
        closed
    });
}
