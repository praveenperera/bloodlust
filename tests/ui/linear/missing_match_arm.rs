//! Every match arm needs a terminal operation

mod support;

use bloodlust::linear::Abort;
use support::encode;

fn main() {
    let _ = encode(|mut open| match open.view().write(b"frame") {
        Ok(()) => open.finish(),
        #[cfg(not(feature = "broken"))]
        Err(error) => open.abort(Abort::Failed(error)),
        #[cfg(feature = "broken")]
        Err(error) => drop(error), //~ expected `Closed<'_, Encoder>`, found `()`
    });
}
