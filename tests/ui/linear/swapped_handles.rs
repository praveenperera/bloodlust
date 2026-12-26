//! Nested handles of the same type cannot trade places

mod support;

use bloodlust::linear::run;
use core::mem::swap;
use support::encoder;

fn main() {
    swap(&mut 1, &mut 2);

    let _ = run(encoder(), |mut outer| {
        let _ = run(encoder(), |mut inner| {
            let _ = outer.view().write(b"outer");
            let _ = inner.view().write(b"inner");
            #[cfg(feature = "broken")]
            swap(&mut outer, &mut inner); //~ borrowed data escapes outside of closure
            inner.finish()
        });
        outer.finish()
    });
}
