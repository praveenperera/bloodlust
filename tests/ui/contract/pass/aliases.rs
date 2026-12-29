//! One contract for each function is accepted under any name, also when the functions are nested

use bloodlust::{contract, contract as c};

#[c(effects())]
fn renamed() -> u8 {
    1
}

#[c(effects())]
fn outer() -> u8 {
    #[c(effects(), no_alloc(runtime))]
    fn guarded() {}
    let _: fn() = guarded;
    #[c(effects())]
    fn inner() -> u8 {
        #[contract(effects())]
        fn innermost() -> u8 {
            2
        }
        innermost()
    }
    inner()
}

// neither the text of the crate nor code that is left out counts as a contract
#[c(effects())]
fn similar() -> &'static str {
    #[cfg(any())]
    const _: &str = "contract";
    "#[cfg(any())] const _: &str = \"bloodlust contract\";"
}

#[c(effects())]
fn empty() {}

#[c(effects())]
fn attributes() -> u8 {
    #![allow(unused_variables)]
    let unused = 1;
    3
}

macro_rules! block {
    ($name:ident, $body:block) => {
        #[c(effects())]
        fn $name() -> u8 $body
    };
}

block!(from_block, { 4 });

fn main() {
    empty();
    assert_eq!([renamed(), outer(), attributes(), from_block()], [1, 2, 3, 4]);
    assert_eq!(similar().len(), 51);
}
