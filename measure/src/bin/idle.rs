//! Variant with an installed wrapper and no contracts

use bloodlust::Counting;
use bloodlust_measure::{
    copy::{Copies, CopyWorkload, Request, fill_batch},
    frame::{Frame, FrameWorkload, Frames, Scene, render, render_inline},
    worker::{Accounting, Job, Task, serve},
};
use color_eyre::eyre::Result;
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

struct Idle;

impl Frames for Idle {
    #[inline(always)]
    fn draw(sample: u16, scene: &Scene, pixels: &mut Frame) {
        draw(sample, scene, pixels);
    }
}

#[inline(never)]
fn draw(sample: u16, scene: &Scene, pixels: &mut Frame) {
    render(sample, scene, pixels);
}

struct IdleInline;

impl Frames for IdleInline {
    #[inline(always)]
    fn draw(sample: u16, scene: &Scene, pixels: &mut Frame) {
        draw_inline(sample, scene, pixels);
    }
}

#[inline(never)]
fn draw_inline(sample: u16, scene: &Scene, pixels: &mut Frame) {
    render_inline(sample, scene, pixels);
}

impl Copies for Idle {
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
    fill_batch::<Idle>(input, requests, outputs);
}

fn main() -> Result<()> {
    serve(
        Accounting::Idle,
        &[
            Task::new::<FrameWorkload<Idle>>(Job::Frame),
            Task::new::<FrameWorkload<IdleInline>>(Job::FrameInline),
            Task::new::<CopyWorkload<Idle>>(Job::Copy),
        ],
    )
}
