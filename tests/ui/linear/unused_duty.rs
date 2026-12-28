//! Ignoring an obligation, or an error that contains one, is reported as unused

#![deny(unused_must_use)]

use bloodlust::linear::{Duty, Unfinished, drain, try_drain};

fn main() {}

fn ignore_duty() {
    #[cfg(not(feature = "broken"))]
    Duty::new().fulfil();
    #[cfg(feature = "broken")]
    Duty::new(); //~ unused `Duty` that must be used
}

fn ignore_rest(duties: Vec<Duty>) {
    let end = |duty: Duty| {
        duty.fulfil();
        Err("failed")
    };
    #[cfg(not(feature = "broken"))]
    if let Err(Unfinished { value, .. }) = try_drain(duties, end) {
        drain(value, Duty::fulfil);
    }
    #[cfg(feature = "broken")]
    try_drain(duties, end); //~ unused `Result` that must be used
}
