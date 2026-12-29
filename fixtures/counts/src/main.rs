//! Counts requests on the same calls that the checker analyzes

use std::{hint::black_box, panic::catch_unwind};

use bl::{Counting, Limits, Run, check, contract, prepare_counting};
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

#[derive(Default)]
struct Counts {
    copies: u64,
    relocations: u64,
}

#[contract(effects(), no_copy)]
fn capacity(n: usize) -> Vec<u8> {
    Vec::with_capacity(n)
}

#[contract(effects(), budget(allocations = 1, copies = 1))]
fn slice(input: &[u8], count: &mut Counts) -> Vec<u8> {
    count.copies += 1;
    input.to_vec()
}

#[contract(effects())]
fn boxed(n: usize) -> Box<usize> {
    Box::new(n)
}

#[contract(effects(), budget(allocations = 1, runtime))]
fn append(output: &mut Vec<u8>, twice: bool, count: &mut Counts) {
    let before = output.as_ptr();
    let live = !output.is_empty();
    output.push(0);
    count.relocations += u64::from(live && before != output.as_ptr());
    if twice {
        let before = output.as_ptr();
        output.push(1);
        count.relocations += u64::from(before != output.as_ptr());
    }
}

#[contract(effects(), budget(allocations = 4, copies = 2))]
fn text(s: &str, count: &mut Counts) -> String {
    let mut output = String::with_capacity(128);
    output.push_str(s);
    count.copies += 1;
    let before = output.as_ptr();
    output.push_str(s);
    count.copies += 1;
    count.relocations += u64::from(!s.is_empty() && before != output.as_ptr());
    output
}

#[contract(effects())]
fn collect(input: &[u8]) -> Vec<usize> {
    input.iter().map(|&byte| usize::from(byte)).collect()
}

#[derive(Clone)]
struct Header {
    bytes: Vec<u8>,
    name: String,
    body: Box<[u8]>,
}

#[contract(effects(), budget(copies = 3))]
fn hidden(header: &Header, count: &mut Counts) -> Header {
    let result = header.clone();
    count.copies += 3;
    result
}

#[contract(effects(), budget(copies = 3))]
fn bulk(input: &[u8], out: &mut [u8], count: &mut Counts) {
    out.copy_from_slice(input);
    count.copies += 1;
    black_box(&out);
    out.clone_from_slice(input);
    count.copies += 1;
    black_box(&out);
    // SAFETY: the lengths match after copy_from_slice and the slices cannot overlap
    unsafe { std::ptr::copy_nonoverlapping(input.as_ptr(), out.as_mut_ptr(), input.len()) };
    count.copies += 1;
}

#[contract(effects(), no_copy)]
fn shifts(out: &mut Vec<u8>, count: &mut Counts) {
    let before = out.as_ptr();
    let live = !out.is_empty();
    out.insert(0, 1);
    count.relocations += u64::from(live) + u64::from(live && before != out.as_ptr());
    out.remove(0);
    count.relocations += u64::from(live);
    if out.len() > 1 {
        drop(out.drain(..1));
        count.relocations += 1;
    }
}

struct Tail;

impl Drop for Tail {
    fn drop(&mut self) {
        black_box(Box::new(1));
    }
}

#[contract(effects(), budget(allocations = 2, runtime))]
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

#[contract(effects(), steps, no_copy)]
fn advance(steps: &mut bl::Steps<'_>, n: usize) -> Result<(), bl::StepsExhausted> {
    for _ in 0..n {
        steps.tick()?;
    }
    Ok(())
}

fn measure<T>(name: &str, run: impl FnOnce(&mut Counts) -> T) {
    let mut count = Counts::default();
    let Run::Within { value, usage } =
        check(Limits::requests(u64::MAX), || run(&mut count)).unwrap()
    else {
        panic!("meter failed")
    };
    black_box(value);
    println!(
        "{name} {} {} {}",
        usage.requests(),
        count.copies,
        count.relocations
    );
}

fn main() {
    prepare_counting().unwrap();
    for n in [0, 1, 2, 64, 256] {
        let input = vec![1; n];
        let mut steps = bl::Steps::new(n as u64);
        measure("advance", |_| advance(&mut steps, n).unwrap());
        assert_eq!(steps.used(), n as u64);
        measure("capacity", |_| capacity(n));
        measure("slice", |count| slice(&input, count));
        measure("boxed", |_| boxed(n));
        let mut out = vec![0; n];
        measure("append", |count| append(&mut out, n != 0, count));
        let s = "x".repeat(n);
        measure("text", |count| text(&s, count));
        measure("collect", |_| collect(&input));
        let header = Header {
            bytes: input.clone(),
            name: s,
            body: input.clone().into_boxed_slice(),
        };
        measure("hidden", |count| {
            let Header { bytes, name, body } = hidden(&header, count);
            (bytes, name, body)
        });
        let mut buffer = vec![0; n];
        measure("bulk", |count| bulk(&input, &mut buffer, count));
        measure("shifts", |count| shifts(&mut buffer, count));
        measure("recursion", |_| recursion(n));
        if n <= 2 {
            measure("limited", |_| limited(n, Tail));
            measure("caller", |_| caller(n));
        }
    }
    assert!(catch_unwind(|| caller(3)).is_err());
}
