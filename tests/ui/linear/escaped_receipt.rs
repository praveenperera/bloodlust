//! A receipt cannot be stored outside its scope

mod support;

use bloodlust::linear::run;
use support::encoder;

fn main() {
    let mut kept = None;
    let _ = run(encoder(), |open| {
        let closed = open.finish();
        #[cfg(not(feature = "broken"))]
        {
            kept = Some(1);
            closed
        }
        #[cfg(feature = "broken")]
        {
            kept = Some(closed); //~ borrowed data escapes outside of closure
            unreachable!()
        }
    });
    drop(kept);
}
