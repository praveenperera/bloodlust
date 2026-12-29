//! Runs one guarded call per process, selected by the first argument
//!
//! Prints `body` when the guarded body ran and `returned` when the guarded function returned

use std::{alloc::System, env, hint::black_box, mem};

use bloodlust::{
    __private::enter_budget, Counting, Limits, Run, check, prepare_counting,
};

#[global_allocator]
static HEAP: Counting<System> = Counting::new(System);

fn guarded(limits: Limits, body: impl FnOnce()) {
    let _guard = enter_budget(limits, "consumer::guarded");
    println!("body");
    body();
}

fn request(bytes: usize) {
    drop(black_box(Vec::<u8>::with_capacity(black_box(bytes))));
}

struct GuardedOnDrop;

impl Drop for GuardedOnDrop {
    fn drop(&mut self) {
        guarded(Limits::requests(9), || ());
    }
}

fn main() {
    let case = env::args().nth(1).expect("a case name");
    // the first line allocates the buffer of standard output, which no case should measure
    println!("start");

    if case != "unprepared" {
        prepare_counting().expect("the counting allocator is installed");
    }

    match case.as_str() {
        "within" => guarded(Limits::both(1, 32), || request(32)),
        "unprepared" => guarded(Limits::requests(9), || ()),
        "requests" => guarded(Limits::requests(0), || request(32)),
        "bytes" => guarded(Limits::bytes(31), || request(32)),
        "both" => guarded(Limits::NONE, || request(32)),
        "incomplete" => guarded(Limits::requests(9), || {
            mem::forget(enter_budget(Limits::NONE, "consumer::forgotten"));
        }),
        "body-panic" => guarded(Limits::NONE, || {
            request(32);
            panic!("body failed");
        }),
        "unwinding" => {
            let _entry = GuardedOnDrop;
            panic!("first failure");
        }
        // a violation stays an ordinary value when nothing asserts it
        "decision" => match check(Limits::NONE, || request(32)) {
            Ok(Run::Exceeded { usage, .. }) => {
                assert_eq!((usage.requests(), usage.bytes()), (1, 32));
            }
            other => panic!("expected an exceeded run, got {other:?}"),
        },
        other => panic!("unknown case {other}"),
    }

    println!("returned");
}
