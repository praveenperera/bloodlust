//! An open handle cannot be stored outside its scope

mod support;

use bloodlust::linear::run;
use support::encoder;

fn main() {
    let mut kept = None;
    let _ = run(encoder(), |open| {
        #[cfg(not(feature = "broken"))]
        {
            kept = Some(1);
            open.finish()
        }
        #[cfg(feature = "broken")]
        {
            kept = Some(open); //~ borrowed data escapes outside of closure
            unreachable!()
        }
    });
    drop(kept);
}
