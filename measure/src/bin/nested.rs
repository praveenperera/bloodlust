//! Variant whose guarded functions call other guarded functions

use bloodlust::{Counting, contract};
use bloodlust_measure::{
    copy::{Copies, CopyWorkload, Request, fill_batch},
    empty::{Empties, EmptyWorkload},
    frame::{Frame, FrameWorkload, Frames, Scene, render, render_inline},
    worker::{Accounting, Job, Task, serve},
};
use color_eyre::eyre::Result;
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

struct Nested;

impl Frames for Nested {
    #[inline(always)]
    fn draw(sample: u16, scene: &Scene, pixels: &mut Frame) {
        draw(sample, scene, pixels);
    }
}

#[contract(effects(), no_alloc(runtime))]
#[inline(never)]
fn draw(sample: u16, scene: &Scene, pixels: &mut Frame) {
    draw_inner(sample, scene, pixels);
}

#[contract(effects(), no_alloc(runtime))]
fn draw_inner(sample: u16, scene: &Scene, pixels: &mut Frame) {
    render(sample, scene, pixels);
}

struct NestedInline;

impl Frames for NestedInline {
    #[inline(always)]
    fn draw(sample: u16, scene: &Scene, pixels: &mut Frame) {
        draw_inline(sample, scene, pixels);
    }
}

#[contract(effects(), no_alloc(runtime))]
#[inline(never)]
fn draw_inline(sample: u16, scene: &Scene, pixels: &mut Frame) {
    draw_inline_inner(sample, scene, pixels);
}

#[contract(effects(), no_alloc(runtime))]
fn draw_inline_inner(sample: u16, scene: &Scene, pixels: &mut Frame) {
    render_inline(sample, scene, pixels);
}

impl Copies for Nested {
    #[inline(always)]
    fn copy(input: &[u8]) -> Vec<u8> {
        copy(input)
    }

    #[inline(always)]
    fn copy_batch(input: &[u8], requests: &[Request], outputs: &mut Vec<Vec<u8>>) {
        copy_batch(input, requests, outputs);
    }
}

#[contract(effects(), budget(allocations = 1, bytes = 1024, runtime))]
#[inline(never)]
fn copy(input: &[u8]) -> Vec<u8> {
    input.to_vec()
}

#[contract(effects(), budget(allocations = 64, bytes = 65_536, runtime))]
#[inline(never)]
fn copy_batch(input: &[u8], requests: &[Request], outputs: &mut Vec<Vec<u8>>) {
    fill_batch::<Nested>(input, requests, outputs);
}

impl Empties for Nested {
    #[inline(always)]
    fn empty(value: u64) -> u64 {
        empty(value)
    }
}

#[contract(effects(), no_alloc(runtime))]
#[inline(never)]
fn empty(value: u64) -> u64 {
    empty_inner(value)
}

#[contract(effects(), no_alloc(runtime))]
fn empty_inner(value: u64) -> u64 {
    value
}

fn main() -> Result<()> {
    serve(
        Accounting::Guarded,
        &[
            Task::new::<FrameWorkload<Nested>>(Job::Frame),
            Task::new::<FrameWorkload<NestedInline>>(Job::FrameInline),
            Task::new::<CopyWorkload<Nested>>(Job::Copy),
            Task::new::<EmptyWorkload<Nested>>(Job::Empty),
        ],
    )
}
