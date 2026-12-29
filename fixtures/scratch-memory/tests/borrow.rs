//! Exercise both sides of each size limit on a prepared thread

use std::{alloc::System, process::Command};

use bloodlust::{Counting, Limits, Run, check, prepare_counting};
use scratch_memory::{Short, count_matches, lowercase};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

fn measured(space: &mut [u8], prefix: &[u8], words: &[&[u8]]) -> Result<usize, Short> {
    prepare_counting().unwrap();
    let run = check(Limits::NONE, || count_matches(space, prefix, words)).unwrap();
    let Run::Within { value, usage } = run else {
        panic!("expected zero requests, got {run:?}");
    };
    assert_eq!((usage.requests(), usage.bytes()), (0, 0));
    value
}

#[test]
fn exact_fit_reuses_the_tail_for_each_word() {
    let mut space = [0; 6];
    assert_eq!(
        measured(&mut space, b"Ru", &[b"Rust", b"dust", b"RUBY"]),
        Ok(2)
    );
    assert_eq!(&space, b"ruruby");
    assert_eq!(measured(&mut space, b"CAT", &[b"c", b"Cat"]), Ok(1));
    assert_eq!(&space, b"catcat");
}

#[test]
fn prefix_one_byte_too_long_leaves_the_whole_buffer_available() {
    let mut space = [b'!'; 3];
    assert_eq!(measured(&mut space, b"Rust", &[]), Err(Short::Prefix));
    assert_eq!(&space, b"!!!");
    assert_eq!(measured(&mut space, b"RUs", &[]), Ok(0));
    assert_eq!(&space, b"rus");
}

#[test]
fn word_one_byte_too_long_preserves_the_prefix_and_allows_an_exact_retry() {
    let mut space = [0; 5];
    assert_eq!(
        measured(&mut space, b"Ru", &[b"RUN", b"Rust"]),
        Err(Short::Word)
    );
    assert_eq!(&space, b"rurun");
    assert_eq!(measured(&mut space, b"U", &[b"UnIt"]), Ok(1));
    assert_eq!(&space, b"uunit");
}

#[test]
fn the_live_prefix_survives_a_failed_borrow_and_a_full_tail_retry() {
    let mut space = [0; 5];
    let (prefix, rest) = lowercase(&mut space, b"Ru").unwrap();
    assert_eq!(lowercase(rest, b"Rust"), None);
    let (word, unused) = lowercase(rest, b"RUN").unwrap();
    assert_eq!(prefix, b"ru");
    assert_eq!(word, b"run");
    assert!(unused.is_empty());
}

#[test]
fn allocating_the_workspace_breaks_the_runtime_contract() {
    let output = Command::new(env!("CARGO_BIN_EXE_scratch-memory"))
        .arg("--heap")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(101), "{output:?}");
    assert!(output.stdout.is_empty());
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(
        message.contains(
            "bloodlust: contract budget exceeded in `scratch_memory::count_with_heap`: \
            1 of 0 allowed requests and 6 of 0 allowed bytes"
        ),
        "{message}"
    );
}
