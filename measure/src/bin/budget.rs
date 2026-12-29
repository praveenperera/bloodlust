//! Variant whose functions have a positive budget

use bloodlust::{Counting, contract};
use bloodlust_measure::{
    copy::{Copies, CopyWorkload, Request, fill_batch},
    frame::{Frame, FrameWorkload, Frames, Scene, render, render_inline},
    worker::{Accounting, Job, Task, serve},
};
use color_eyre::eyre::Result;
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

struct Budget;

impl Frames for Budget {
    #[inline(always)]
    fn draw(sample: u16, scene: &Scene, pixels: &mut Frame) {
        draw(sample, scene, pixels);
    }
}

#[contract(effects(), budget(allocations = 4, bytes = 4096, runtime))]
#[inline(never)]
fn draw(sample: u16, scene: &Scene, pixels: &mut Frame) {
    render(sample, scene, pixels);
}

struct BudgetInline;

impl Frames for BudgetInline {
    #[inline(always)]
    fn draw(sample: u16, scene: &Scene, pixels: &mut Frame) {
        draw_inline(sample, scene, pixels);
    }
}

#[contract(effects(), budget(allocations = 4, bytes = 4096, runtime))]
#[inline(never)]
fn draw_inline(sample: u16, scene: &Scene, pixels: &mut Frame) {
    render_inline(sample, scene, pixels);
}

impl Copies for Budget {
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

#[inline(never)]
fn copy_batch(input: &[u8], requests: &[Request], outputs: &mut Vec<Vec<u8>>) {
    fill_batch::<Budget>(input, requests, outputs);
}

fn main() -> Result<()> {
    serve(
        Accounting::Guarded,
        &[
            Task::new::<FrameWorkload<Budget>>(Job::Frame),
            Task::new::<FrameWorkload<BudgetInline>>(Job::FrameInline),
            Task::new::<CopyWorkload<Budget>>(Job::Copy),
        ],
    )
}
