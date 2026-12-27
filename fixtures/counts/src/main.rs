//! Counts requests on the same calls that the checker analyzes

use std::{hint::black_box, panic::catch_unwind};

use bl::{Counting, Limits, Run, check, contract, prepare_thread};
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

#[contract(effects())]
fn capacity(n: usize) -> Vec<u8> {
    Vec::with_capacity(n)
}

#[contract(effects())]
fn slice(input: &[u8]) -> Vec<u8> {
    input.to_vec()
}

#[contract(effects())]
fn boxed(n: usize) -> Box<usize> {
    Box::new(n)
}

#[contract(effects())]
fn append(output: &mut Vec<u8>, twice: bool) {
    output.push(0);
    if twice {
        output.push(1);
    }
}

#[contract(effects(), budget(allocations = 4))]
fn text(s: &str) -> String {
    let mut output = String::with_capacity(128);
    output.push_str(s);
    output.push_str(s);
    output
}

#[contract(effects())]
fn collect(input: &[u8]) -> Vec<usize> {
    input.iter().map(|&byte| usize::from(byte)).collect()
}

struct Tail;

impl Drop for Tail {
    fn drop(&mut self) {
        black_box(Box::new(1));
    }
}

#[contract(effects(), budget(allocations = 2))]
fn limited(n: usize, _tail: Tail) {
    for i in 0..n {
        black_box(boxed(i));
    }
}

#[contract(effects())]
fn caller(n: usize) {
    limited(n, Tail);
}

#[contract(effects())]
fn recursion(n: usize) {
    if n != 0 {
        black_box(boxed(n));
        recursion(n - 1);
    }
}

fn measure<T>(name: &str, run: impl FnOnce() -> T) {
    let Run::Within { value, usage } = check(Limits::requests(u64::MAX), run).unwrap() else {
        panic!("meter failed")
    };
    black_box(value);
    println!("{name} {}", usage.requests());
}

fn main() {
    prepare_thread().unwrap();
    for n in [0, 1, 2, 64, 256] {
        let input = vec![1; n];
        measure("capacity", || capacity(n));
        measure("slice", || slice(&input));
        measure("boxed", || boxed(n));
        let mut out = vec![0; n];
        measure("append", || append(&mut out, n != 0));
        let s = "x".repeat(n);
        measure("text", || text(&s));
        measure("collect", || collect(&input));
        measure("recursion", || recursion(n));
        if n <= 2 {
            measure("limited", || limited(n, Tail));
            measure("caller", || caller(n));
        }
    }
    assert!(catch_unwind(|| caller(3)).is_err());
}
