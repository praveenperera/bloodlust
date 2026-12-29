//! Variant whose functions may not allocate at all

use bloodlust::{Counting, contract};
use bloodlust_measure::{
    empty::{Empties, EmptyWorkload},
    frame::{Frame, FrameWorkload, Frames, Scene, render, render_inline},
    worker::{Accounting, Job, Task, serve},
};
use color_eyre::eyre::Result;
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

struct Zero;

impl Frames for Zero {
    #[inline(always)]
    fn draw(sample: u16, scene: &Scene, pixels: &mut Frame) {
        draw(sample, scene, pixels);
    }
}

#[contract(effects(), no_alloc(runtime))]
#[inline(never)]
fn draw(sample: u16, scene: &Scene, pixels: &mut Frame) {
    render(sample, scene, pixels);
}

struct ZeroInline;

impl Frames for ZeroInline {
    #[inline(always)]
    fn draw(sample: u16, scene: &Scene, pixels: &mut Frame) {
        draw_inline(sample, scene, pixels);
    }
}

#[contract(effects(), no_alloc(runtime))]
#[inline(never)]
fn draw_inline(sample: u16, scene: &Scene, pixels: &mut Frame) {
    render_inline(sample, scene, pixels);
}

impl Empties for Zero {
    #[inline(always)]
    fn empty(value: u64) -> u64 {
        empty(value)
    }
}

#[contract(effects(), no_alloc(runtime))]
#[inline(never)]
fn empty(value: u64) -> u64 {
    value
}

fn main() -> Result<()> {
    serve(
        Accounting::Guarded,
        &[
            Task::new::<FrameWorkload<Zero>>(Job::Frame),
            Task::new::<FrameWorkload<ZeroInline>>(Job::FrameInline),
            Task::new::<EmptyWorkload<Zero>>(Job::Empty),
        ],
    )
}
