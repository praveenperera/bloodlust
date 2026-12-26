//! Budgeted bodies keep their control flow, inference and attributes without new warnings

use std::{fmt::Display, num::ParseIntError};

use bloodlust::contract;

#[contract(effects(), no_alloc)]
fn early(leave: bool) -> u8 {
    if leave {
        return 1;
    }
    2
}

#[contract(effects(), budget(allocations = 1))]
fn question(text: &str) -> Result<u8, Box<dyn std::error::Error>> {
    let value: u8 = text.parse()?;
    Ok(value)
}

#[contract(effects(), no_alloc)]
fn labeled(limit: u8) -> u8 {
    'outer: loop {
        let mut n = 0;
        loop {
            n += 1;
            if n > limit {
                break 'outer n;
            }
        }
    }
}

#[contract(effects(), no_alloc)]
fn iterator(input: &[u8]) -> impl Iterator<Item = u8> + '_ {
    input.iter().copied()
}

#[contract(effects(), no_alloc)]
fn nested_impl(text: &str) -> Result<(impl Display, u8), ParseIntError> {
    let value = text.parse::<u8>()?;
    Ok((value, value))
}

#[contract(effects(), budget(bytes = 64))]
fn coerced() -> Box<dyn Fn(&str) -> usize> {
    Box::new(|text| text.len())
}

#[contract(effects(), no_alloc)]
fn borrowed<'a, 'b>(left: &'a mut [u8], _right: &'b u8) -> &'a mut u8
where
    'b: 'a,
{
    &mut left[0]
}

#[contract(effects(), no_alloc)]
fn call() -> u8 {
    one()
}

fn one() -> u8 {
    1
}

#[contract(effects(), no_alloc)]
fn diverges() -> ! {
    panic!("user")
}

/// Documentation stays in place
#[contract(effects(), no_alloc)]
#[must_use]
#[inline(never)]
pub(crate) extern "Rust" fn attributes() -> u8 {
    #![allow(unused_variables)]
    let unused = 1;
    2
}

macro_rules! frame {
    ($name:ident, $limit:literal, $output:ty, $body:block) => {
        #[contract(effects(), budget(bytes = $limit))]
        fn $name() -> $output $body
    };
    ($item:item) => {
        #[contract(effects(), no_alloc)]
        $item
    };
}

frame!(from_block, 64, u8, { 3 });
frame!(
    fn from_item() -> u8 {
        4
    }
);

fn main() {
    let _: fn(bool) -> u8 = early;
    let _: fn(&str) -> Result<u8, Box<dyn std::error::Error>> = question;
    let _: fn(u8) -> u8 = labeled;
    let _ = |input| iterator(input).count();
    let _ = |text| nested_impl(text).map(|(value, _)| value.to_string());
    let _: fn() -> Box<dyn Fn(&str) -> usize> = coerced;
    let _ = |input, other| *borrowed(input, other);
    let _: fn() -> ! = diverges;
    let _: [fn() -> u8; 4] = [call, attributes, from_block, from_item];
}
