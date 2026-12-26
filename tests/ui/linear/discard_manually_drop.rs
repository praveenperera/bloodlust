//! `ManuallyDrop` hides the handle but does not stand in for a receipt

mod support;

use core::mem::ManuallyDrop;
use support::encode;

fn main() {}

fn finish_after_hiding() {
    let _ = encode(|open| {
        let _hidden = ManuallyDrop::new(open);
        #[cfg(not(feature = "broken"))]
        let open = ManuallyDrop::into_inner(_hidden);
        open.finish() //~ use of moved value: `open`
    });
}

fn return_after_hiding() {
    let _ = encode(|open| {
        let _hidden = ManuallyDrop::new(open);
        #[cfg(not(feature = "broken"))]
        return ManuallyDrop::into_inner(_hidden).finish();
        #[cfg(feature = "broken")]
        () //~ expected `Closed<'_, Encoder>`, found `()`
    });
}
