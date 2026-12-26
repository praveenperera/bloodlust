//! A private constructor keeps the owner inside its adapter

mod support;

#[cfg(feature = "broken")]
use bloodlust::linear::run;
use support::encode;

#[cfg(not(feature = "broken"))]
fn main() {
    let _ = encode(|open| open.finish());
}

#[cfg(feature = "broken")]
fn main() {
    let encoder = support::Encoder {
        written: Vec::new(), //~ field `written` of struct `Encoder` is private
    };
    let _ = run(encoder, |open| open.finish());
}
