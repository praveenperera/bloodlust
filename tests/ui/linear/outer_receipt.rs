//! A nested scope of the same type cannot return the receipt of its outer scope

mod support;

use bloodlust::linear::run;
use support::encoder;

fn main() {
    let _ = run(encoder(), |outer| {
        let outer_receipt = outer.finish();
        let _ = run(encoder(), |inner| {
            let inner_receipt = inner.finish();
            #[cfg(not(feature = "broken"))]
            return inner_receipt;
            #[cfg(feature = "broken")]
            outer_receipt //~ lifetime may not live long enough
        });

        #[cfg(not(feature = "broken"))]
        return outer_receipt;
        #[cfg(feature = "broken")]
        unreachable!()
    });
}
