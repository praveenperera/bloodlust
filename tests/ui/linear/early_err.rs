//! An error cannot leave the scope without an abort

mod support;

use bloodlust::linear::Abort;
use support::{EncodeError, encode};

fn main() {
    let broken = std::env::args().count() > 1;

    let _ = encode(|open| {
        if broken {
            #[cfg(not(feature = "broken"))]
            return open.abort(Abort::Failed(EncodeError));
            #[cfg(feature = "broken")]
            return Err(EncodeError); //~ expected `Closed<'_, Encoder>`, found `Result<_, EncodeError>`
        }

        open.finish()
    });
}
