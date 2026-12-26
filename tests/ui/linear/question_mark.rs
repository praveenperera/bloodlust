//! A bare `?` cannot leave the scope while the handle is open

mod support;

use bloodlust::linear::Abort;
use support::encode;

fn main() {
    let _ = encode(|mut open| {
        #[cfg(not(feature = "broken"))]
        if let Err(error) = open.view().write(b"frame") {
            return open.abort(Abort::Failed(error));
        }
        #[cfg(feature = "broken")]
        open.view().write(b"frame")?; //~ cannot use the `?` operator in a closure that returns `Closed<'_, Encoder>`

        open.finish()
    });
}
