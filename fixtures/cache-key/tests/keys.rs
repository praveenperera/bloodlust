//! Checks the text of the keys, and what a run notices of the mistakes in the program

use std::{
    alloc::System,
    mem::MaybeUninit,
    process::{Command, Output},
};

use bloodlust::{Counting, Limits, Run, Scratch, check, prepare_counting};
use cache_key::{KeyError, Refused, Request, WORK, batch_keys, cache_key};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

const fn request<'a>(host: &'a str, target: &'a str) -> Request<'a> {
    Request { host, target }
}

#[track_caller]
fn assert_key(target: &str, expected: Result<&str, Refused>) {
    let mut buffer = [MaybeUninit::uninit(); 2 * WORK];
    let space = Scratch::new(&mut buffer);
    let run = check(Limits::NONE, || {
        cache_key(&space, request("Example.ORG", target))
    })
    .unwrap();
    let Run::Within { value, usage } = run else {
        panic!("{target} used the heap");
    };
    assert_eq!((usage.requests(), usage.bytes()), (0, 0));

    match (value, expected) {
        (Ok(key), Ok(expected)) => {
            let key = str::from_utf8(key.as_bytes()).unwrap();
            assert_eq!(key.strip_prefix("example.org"), Some(expected), "{target}");
        }
        (Err(KeyError::Refused(refused)), Err(expected)) => assert_eq!(refused, expected),
        (value, expected) => panic!("{target}: {value:?} instead of {expected:?}"),
    }
}

#[test]
fn requests_with_the_same_meaning_have_the_same_key() {
    prepare_counting().unwrap();
    for (target, key) in [
        ("/", "/"),
        ("//a//", "//a//"),
        ("/a/b/../c", "/a/c"),
        ("/a/./b/.", "/a/b/"),
        ("/a/b/..", "/a/"),
        ("/../../a", "/a"),
        ("/..", "/"),
        ("/%2e%2E/%61%2fb", "/a%2Fb"),
        ("/~a-b_c.d", "/~a-b_c.d"),
        ("/a+b?a+b=%2b", "/a%2Bb?a%20b=%2B"),
        ("/?", "/"),
        ("/?&&b&a=", "/?a=&b="),
        ("/?a=1=2", "/?a=1%3D2"),
        ("/?utm_source=x", "/"),
        ("/?UTM_x=1&utm=2", "/?UTM_x=1&utm=2"),
        // values of one name keep their order
        ("/?b=2&a=9&b=1&a=0", "/?a=9&a=0&b=2&b=1"),
        ("/caf%c3%a9?q=%E2%82%AC", "/caf%C3%A9?q=%E2%82%AC"),
    ] {
        assert_key(target, Ok(key));
    }
}

#[test]
fn a_bad_request_is_refused_for_its_own_reason() {
    prepare_counting().unwrap();
    for target in ["", "a", "?a=b", "/%", "/%4", "/%4g", "/a?b=%+1"] {
        assert_key(target, Err(Refused::Malformed));
    }
    assert_key(&format!("/{}", "a".repeat(WORK)), Err(Refused::TooLarge));
    // the text fits, and the list of its segments does not
    assert_key(&"/a".repeat(WORK / 4), Err(Refused::TooLarge));
}

#[test]
fn a_refused_request_does_not_stop_its_batch() {
    prepare_counting().unwrap();
    let mut buffer = [MaybeUninit::uninit(); 2 * WORK];
    let space = Scratch::new(&mut buffer);
    let requests = [request("a", "/%"), request("b", "/?y&x")];
    let keys = batch_keys(&space, &requests).unwrap();
    assert_eq!(keys.len(), 2);
    assert_eq!(*keys[0].as_ref().unwrap_err(), Refused::Malformed);
    assert_eq!(keys[1].as_ref().unwrap().as_bytes(), b"b/?x=&y=");
}

fn program(control: &str, input: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cache-key"))
        .args([control, input])
        .output()
        .unwrap()
}

#[track_caller]
fn assert_prints(control: &str, input: &str, expected: &str) {
    let output = program(control, input);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(str::from_utf8(&output.stdout), Ok(expected));
}

#[test]
fn a_run_only_notices_the_heap_once_the_buffer_is_full() {
    let fits = "a".repeat(100);
    let long = "a".repeat(1000);
    for control in ["--allocator", "--program"] {
        assert_prints(control, &fits, "100 bytes\n");

        let output = program(control, &long);
        assert_eq!(output.status.code(), Some(101), "{output:?}");
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(message.contains("contract budget exceeded"), "{message}");
        assert!(message.contains("1000 of 0 allowed bytes"), "{message}");
    }
}

#[test]
fn a_run_never_notices_a_hidden_service() {
    assert_prints("--clock", "example.org", "11 bytes\n");
    assert_prints(
        "--file",
        concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"),
        "0 bytes\n",
    );
}

#[test]
fn an_ordinary_push_ends_the_program_when_the_buffer_is_full() {
    assert_prints("--abort", "example.org", "12 bytes\n");

    let output = program("--abort", &"a".repeat(1000));
    assert_eq!(output.status.code(), None, "{output:?}");
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(
        message.contains("memory allocation of 1000 bytes failed"),
        "{message}"
    );
}
