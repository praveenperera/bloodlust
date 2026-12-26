//! Variant whose frame function only declares services, without a wrapper

use bloodlust::contract;
use bloodlust_measure::{
    frame::{Frame, FrameWorkload, Frames, Scene, render, render_inline},
    worker::{Accounting, Job, Task, serve},
};
use color_eyre::eyre::Result;
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: MiMalloc = MiMalloc;

struct Effects;

impl Frames for Effects {
    #[inline(always)]
    fn draw(sample: u16, scene: &Scene, pixels: &mut Frame) {
        draw(sample, scene, pixels);
    }
}

#[contract(effects())]
#[inline(never)]
fn draw(sample: u16, scene: &Scene, pixels: &mut Frame) {
    render(sample, scene, pixels);
}

struct EffectsInline;

impl Frames for EffectsInline {
    #[inline(always)]
    fn draw(sample: u16, scene: &Scene, pixels: &mut Frame) {
        draw_inline(sample, scene, pixels);
    }
}

#[contract(effects())]
#[inline(never)]
fn draw_inline(sample: u16, scene: &Scene, pixels: &mut Frame) {
    render_inline(sample, scene, pixels);
}

fn main() -> Result<()> {
    serve(
        Accounting::Absent,
        &[
            Task::new::<FrameWorkload<Effects>>(Job::Frame),
            Task::new::<FrameWorkload<EffectsInline>>(Job::FrameInline),
        ],
    )
}
