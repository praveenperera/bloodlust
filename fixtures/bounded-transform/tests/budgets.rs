//! Measures the transformations with a counting allocator in front of mimalloc

use std::process::{Command, Output};

use bl::{Counting, Excess, Limits, Run, prepare_counting};
use bounded_transform::{copy_bytes, invert_into, measured_histogram, try_copy_bytes};
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

const LARGEST: [u8; 4096] = [5; 4096];
const TOO_LARGE: [u8; 4097] = [5; 4097];

#[test]
fn a_copy_within_the_budget_is_returned() {
    prepare_counting().unwrap();
    assert_eq!(copy_bytes(b"frame"), b"frame");
    // the limit is inclusive
    assert_eq!(copy_bytes(&LARGEST), LARGEST);

    let Run::Within { value, usage } = try_copy_bytes(b"frame").unwrap() else {
        panic!("5 bytes fit");
    };
    assert_eq!(value, b"frame");
    assert_eq!((usage.requests(), usage.bytes()), (1, 5));
}

#[test]
fn a_large_copy_keeps_its_value_in_the_fallible_form() {
    prepare_counting().unwrap();
    let Run::Exceeded {
        value,
        usage,
        excess,
    } = try_copy_bytes(&TOO_LARGE).unwrap()
    else {
        panic!("4097 bytes are one too many");
    };
    assert_eq!(value, TOO_LARGE);
    assert_eq!((usage.requests(), usage.bytes()), (1, 4097));
    assert_eq!(excess, Excess::Bytes);
}

#[test]
fn a_large_copy_ends_the_program_in_the_attribute_form() {
    let ordinary = run("4096");
    assert!(ordinary.status.success(), "{ordinary:?}");
    assert_eq!(ordinary.stdout, b"copied 4096 bytes\n");

    let large = run("4097");
    assert_eq!(large.status.code(), Some(101), "{large:?}");
    assert!(large.stdout.is_empty());
    let message = String::from_utf8(large.stderr).unwrap();
    assert!(
        message.contains(
            "bloodlust: contract budget exceeded in `bounded_transform::copy_bytes`: \
            4097 of 4096 allowed bytes"
        ),
        "{message}"
    );
}

fn run(length: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_bounded-transform"))
        .arg(length)
        .output()
        .unwrap()
}

#[test]
fn a_borrowed_buffer_needs_no_budget() {
    prepare_counting().unwrap();
    let mut output = [0; 4];
    assert_eq!(invert_into(&[0x00, 0x0f, 0xff], &mut output), 3);
    assert_eq!(output, [0xff, 0xf0, 0x00, 0]);
}

#[test]
fn requests_of_a_dependency_are_charged_to_the_measured_call() {
    prepare_counting().unwrap();
    // 256 counters of 4 bytes in one request
    let Run::Within { value, usage } = measured_histogram(Limits::both(1, 1024), b"abca").unwrap()
    else {
        panic!("one table fits");
    };
    assert_eq!(value.len(), 256);
    assert_eq!(value.iter().sum::<u32>(), 4);
    assert_eq!([value[97], value[98], value[99]], [2, 1, 1]);
    assert_eq!((usage.requests(), usage.bytes()), (1, 1024));

    let Run::Exceeded { value, excess, .. } = measured_histogram(Limits::NONE, b"abca").unwrap()
    else {
        panic!("the table needs a request");
    };
    assert_eq!(value[97], 2);
    assert_eq!(excess, Excess::Both);
}
