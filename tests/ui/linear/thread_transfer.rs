//! Handles stay on their thread even when the resource itself can move between threads

mod support;

#[cfg(feature = "broken")]
use bloodlust::linear::{Closed, Open};
use std::thread;
use support::{Encoder, encode};

fn main() {}

fn is_send<T: Send>() {}
fn is_sync<T: Sync>() {}

fn assert_markers() {
    is_send::<Encoder>();
    is_sync::<Encoder>();
    #[cfg(feature = "broken")]
    is_send::<Open<'_, Encoder>>(); //~ `*mut ()` cannot be sent between threads safely
    #[cfg(feature = "broken")]
    is_sync::<Open<'_, Encoder>>(); //~ `*mut ()` cannot be shared between threads safely
    #[cfg(feature = "broken")]
    is_send::<Closed<'_, Encoder>>(); //~ `*mut ()` cannot be sent between threads safely
    #[cfg(feature = "broken")]
    is_sync::<Closed<'_, Encoder>>(); //~ `*mut ()` cannot be shared between threads safely
}

fn finish_on_another_thread() {
    let _ = encode(|open| {
        thread::scope(|scope| {
            let frame = String::new();
            #[cfg(feature = "broken")]
            let frame = open;
            scope.spawn(move || drop(frame)); //~ `*mut ()` cannot be sent between threads safely
        });

        #[cfg(not(feature = "broken"))]
        return open.finish();
        #[cfg(feature = "broken")]
        unreachable!()
    });
}
