//! A stored handle must come back out before the scope returns

mod support;

use support::encode;

fn main() {}

fn finish_after_storing() {
    let _ = encode(|open| {
        let _stored = Some(open);
        #[cfg(not(feature = "broken"))]
        let Some(open) = _stored else { unreachable!() };
        open.finish() //~ use of moved value: `open`
    });
}

fn return_after_storing() {
    let _ = encode(|open| {
        let mut _stored = vec![open];
        #[cfg(not(feature = "broken"))]
        return _stored.remove(0).finish();
        #[cfg(feature = "broken")]
        () //~ expected `Closed<'_, Encoder>`, found `()`
    });
}

fn return_a_possible_receipt() {
    let _ = encode(|open| {
        let mut stored = vec![open];
        let receipt = stored.pop().map(|open| open.finish());
        #[cfg(not(feature = "broken"))]
        return receipt.expect("the handle was stored above");
        #[cfg(feature = "broken")]
        receipt //~ expected `Closed<'_, Encoder>`, found `Option<Closed<'_, Encoder>>`
    });
}
