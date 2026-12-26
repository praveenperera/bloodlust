//! A later scope of the same type cannot return the receipt of an earlier one

mod support;

use bloodlust::linear::run;
use support::encoder;

fn main() {
    #[cfg(feature = "broken")]
    let mut kept = None;

    let _ = run(encoder(), |first| {
        let receipt = first.finish();
        #[cfg(not(feature = "broken"))]
        return receipt;
        #[cfg(feature = "broken")]
        {
            kept = Some(receipt); //~ borrowed data escapes outside of closure
            unreachable!()
        }
    });

    let _ = run(encoder(), |second| {
        let receipt = second.finish();
        #[cfg(feature = "broken")]
        let receipt = kept.unwrap_or(receipt);
        receipt //~ lifetime may not live long enough
    });
}
