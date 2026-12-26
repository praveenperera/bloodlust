//! Functions without a budget run exactly as written, with no thread preparation

use std::time::Instant;

use bloodlust::contract;

#[contract(effects())]
fn none(x: u8) -> u8 {
    x + 1
}

#[contract(effects(clock))]
fn one() -> Instant {
    Instant::now()
}

#[contract(effects(process, env, clock, stdio, net, fs))]
fn unordered() -> u32 {
    std::process::id()
}

#[contract(effects())]
fn parse(text: &str) -> Result<u8, String> {
    let value: u8 = text.parse().map_err(|_| text.to_owned())?;
    if value == 0 {
        return Err("zero".to_owned());
    }
    Ok(value)
}

#[contract(effects())]
fn letters<'a>(text: &'a str) -> impl Iterator<Item = char> + 'a {
    text.chars().rev()
}

// a stable build never checks services, only `cargo bloodlust` rejects this
#[contract(effects())]
fn undeclared_read() -> bool {
    std::fs::read("/nonexistent/bloodlust").is_ok()
}

fn main() {
    assert_eq!(none(1), 2);
    assert!(one().elapsed().as_nanos() < u128::MAX);
    assert_eq!(unordered(), std::process::id());
    assert_eq!(parse("7"), Ok(7));
    assert_eq!(parse("0"), Err("zero".to_owned()));
    assert_eq!(parse("x"), Err("x".to_owned()));
    assert_eq!(letters("abc").collect::<String>(), "cba");
    assert!(!undeclared_read());
}
