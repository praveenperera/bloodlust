//! Variant without a wrapper and without contracts, the baseline of every comparison

use bloodlust_measure::{
    copy::{Copies, CopyWorkload, Request, fill_batch},
    empty::{Empties, EmptyWorkload},
    export::{Direct, ExportWorkload, Scoped},
    frame::{Frame, FrameWorkload, Frames, Scene, render, render_inline},
    steps, storage,
    worker::{Accounting, Job, Task, serve},
};
use color_eyre::eyre::Result;
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: MiMalloc = MiMalloc;

struct Plain;

impl Frames for Plain {
    #[inline(always)]
    fn draw(sample: u16, scene: &Scene, pixels: &mut Frame) {
        draw(sample, scene, pixels);
    }
}

#[inline(never)]
fn draw(sample: u16, scene: &Scene, pixels: &mut Frame) {
    render(sample, scene, pixels);
}

struct PlainInline;

impl Frames for PlainInline {
    #[inline(always)]
    fn draw(sample: u16, scene: &Scene, pixels: &mut Frame) {
        draw_inline(sample, scene, pixels);
    }
}

#[inline(never)]
fn draw_inline(sample: u16, scene: &Scene, pixels: &mut Frame) {
    render_inline(sample, scene, pixels);
}

impl Copies for Plain {
    #[inline(always)]
    fn copy(input: &[u8]) -> Vec<u8> {
        copy(input)
    }

    #[inline(always)]
    fn copy_batch(input: &[u8], requests: &[Request], outputs: &mut Vec<Vec<u8>>) {
        copy_batch(input, requests, outputs);
    }
}

#[inline(never)]
fn copy(input: &[u8]) -> Vec<u8> {
    input.to_vec()
}

#[inline(never)]
fn copy_batch(input: &[u8], requests: &[Request], outputs: &mut Vec<Vec<u8>>) {
    fill_batch::<Plain>(input, requests, outputs);
}

impl Empties for Plain {
    #[inline(always)]
    fn empty(value: u64) -> u64 {
        empty(value)
    }
}

#[inline(never)]
fn empty(value: u64) -> u64 {
    value
}

fn main() -> Result<()> {
    let mut tasks = storage::tasks();
    tasks.extend(steps::tasks());
    tasks.extend([
        Task::new::<FrameWorkload<Plain>>(Job::Frame),
        Task::new::<FrameWorkload<PlainInline>>(Job::FrameInline),
        Task::new::<CopyWorkload<Plain>>(Job::Copy),
        Task::new::<EmptyWorkload<Plain>>(Job::Empty),
        // the scoped protocol does not involve the allocator, so both forms share a program
        Task::new::<ExportWorkload<Direct>>(Job::ExportDirect),
        Task::new::<ExportWorkload<Scoped>>(Job::ExportScoped),
    ]);

    serve(Accounting::Absent, &tasks)
}
