//! Runs every contract on stable, with a budget that notices each request to the heap

use std::{
    alloc::System,
    process::{Command, Output},
};

use bloodlust::{Counting, Limits, Run, check, prepare_counting};
use fixed_storage::{
    Fixed, boxed, consume, grow, named_like_the_heap, rearrange, through_handle, through_reference,
    try_append,
};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

fn without_heap<T>(body: impl FnOnce() -> T) -> T {
    prepare_counting().unwrap();
    let run = check(Limits::NONE, body).unwrap();
    let Run::Within { value, .. } = run else {
        panic!("expected a complete run without a request");
    };

    value
}

fn program(argument: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fixed-storage"))
        .arg(argument)
        .output()
        .unwrap()
}

#[test]
fn vectors_and_boxes_use_the_fixed_storage() {
    let storage = Fixed::new();
    // 7 + (1 + 2 + 3) + 1 + (2 + 3 + 4)
    assert_eq!(without_heap(|| grow(&storage, &[1, 2, 3])), 23);
    assert_eq!(without_heap(|| boxed(&storage)), 42);
    assert_eq!(without_heap(|| through_reference(&&storage)), 5);
    assert_eq!(without_heap(|| named_like_the_heap(&storage)), 6);
    assert_eq!(without_heap(through_handle).unwrap(), 10);
}

#[test]
fn a_vector_is_changed_in_place() {
    let storage = Fixed::new();
    let mut values = Vec::new_in(&storage);
    values.extend_from_slice(&[9, 4, 5, 1, 100]);
    // the odd values 1, 5 and 9 stay, and the first two become 2 and 6
    assert_eq!(without_heap(|| rearrange(&mut values)), Some(108));
    assert!(values.is_empty());

    values.extend_from_slice(&[1, 2, 3]);
    assert_eq!(without_heap(|| consume(values)), 321);
}

#[test]
fn a_full_storage_is_an_error_that_changes_nothing() {
    let storage = Fixed::new();
    let mut values = Vec::new_in(&storage);
    assert_eq!(without_heap(|| try_append(&mut values, &[1, 2])), Ok(()));
    assert!(without_heap(|| try_append(&mut values, &[3; 64])).is_err());
    assert_eq!(values, [1, 2]);
    assert_eq!(without_heap(|| try_append(&mut values, &[3])), Ok(()));
    assert_eq!(values, [1, 2, 3]);
}

#[test]
fn a_hidden_heap_is_only_noticed_once_the_storage_is_full() {
    let global = program("--global");
    assert_eq!(global.status.code(), Some(101), "{global:?}");
    let message = String::from_utf8(global.stderr).unwrap();
    assert!(message.contains("contract budget exceeded"), "{message}");

    // requests to `System` do not pass the counting allocator, so only the static check sees them
    let system = program("--system");
    assert!(system.status.success(), "{system:?}");
    assert_eq!(system.stdout, b"100\n");
}

#[test]
fn an_infallible_operation_aborts_without_storage() {
    let output = program("--abort");
    assert_eq!(output.status.code(), None, "{output:?}");
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(
        message.contains("memory allocation of 400 bytes failed"),
        "{message}"
    );
}
