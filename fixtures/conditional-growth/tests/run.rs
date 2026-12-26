//! Takes both paths of a function whose contract only holds on one of them

use std::process::{Command, Output};

fn append(text: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_conditional-growth"))
        .arg(text)
        .output()
        .unwrap()
}

#[test]
fn an_empty_input_stays_within_the_contract() {
    let output = append("");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"appended 0 bytes\n");
}

#[test]
fn actual_growth_ends_the_program() {
    let output = append("x");
    assert_eq!(output.status.code(), Some(101), "{output:?}");
    assert!(output.stdout.is_empty());
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(
        message.contains("bloodlust: contract budget exceeded in `conditional_growth::append`"),
        "{message}"
    );
}
