//! Frame workload: 4,096 frames of 64 by 64 RGBA pixels in one reused buffer

use std::{hint::black_box, marker::PhantomData, sync::LazyLock};

use color_eyre::eyre::{Result, ensure};

use crate::{noise, worker::Workload};

/// Frames in the whole input
pub const FRAMES: u16 = 4096;

/// Frames in one pass, so that eight passes draw the whole input
pub const PASS_FRAMES: u16 = 512;

const SIDE: usize = 64;
const PIXELS: usize = SIDE * SIDE;
const CHANNELS: usize = 4;

/// Bytes in one frame
pub const FRAME_BYTES: usize = PIXELS * CHANNELS;

/// Output storage of one frame
pub type Frame = [u8; FRAME_BYTES];

/// Preloaded textures that every frame reads
pub struct Scene {
    front: [u8; PIXELS],
    back: [u8; PIXELS],
}

impl Scene {
    fn load() -> Box<Self> {
        let mut scene = Box::new(Self {
            front: [0; PIXELS],
            back: [0; PIXELS],
        });
        for index in 0..PIXELS {
            scene.front[index] = front(index);
            scene.back[index] = back(index);
        }

        scene
    }
}

fn front(index: usize) -> u8 {
    noise(1, index as u64) as u8
}

fn back(index: usize) -> u8 {
    noise(2, index as u64) as u8
}

/// Returns the sample of a frame, different for each frame of a pass
pub const fn sample(frame: u16) -> u16 {
    // multiplying by an odd number permutes the 16-bit integers
    frame.wrapping_mul(40_503).wrapping_add(977)
}

/// Draws one frame with integer operations only
///
/// Always inlined, so the compiler sees it together with the guard of the calling function
#[inline(always)]
pub fn render_inline(sample: u16, scene: &Scene, pixels: &mut Frame) {
    let [tint, fade] = sample.to_le_bytes();
    let fade = u16::from(fade);
    let texels = scene.front.iter().zip(&scene.back);
    for (pixel, (front, back)) in pixels.as_chunks_mut::<CHANNELS>().0.iter_mut().zip(texels) {
        let blend = u16::from(*front) * (256 - fade) + u16::from(*back) * fade;
        pixel[0] = front ^ tint;
        pixel[1] = (blend >> 8) as u8;
        pixel[2] = back.wrapping_add(tint);
        pixel[3] = u8::MAX;
    }
}

/// Draws one frame in a function of its own
///
/// It is compiled once into this library, so every variant runs the same machine code and only the
/// guard differs
#[inline(never)]
pub fn render(sample: u16, scene: &Scene, pixels: &mut Frame) {
    render_inline(sample, scene, pixels);
}

/// Texels of the reference, generated once per process and never shared with a [`Scene`]
static TEXELS: LazyLock<Vec<(u32, u32)>> = LazyLock::new(|| {
    (0..PIXELS)
        .map(|index| (front(index).into(), back(index).into()))
        .collect()
});

/// Computes a frame from its coordinates without any code or storage of [`render_inline`]
pub fn reference(sample: u16) -> Vec<u8> {
    let tint = u32::from(sample) % 256;
    let fade = u32::from(sample) / 256;
    let mut bytes = Vec::with_capacity(FRAME_BYTES);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let (front, back) = TEXELS[y * SIDE + x];
            let red = (front | tint) - (front & tint);
            let green = (front * (256 - fade) + back * fade) / 256;
            let blue = (back + tint) % 256;
            bytes.extend([red, green, blue, 255].map(|channel| channel as u8));
        }
    }

    bytes
}

/// Compares every byte of a frame with its reference
///
/// # Errors
///
/// Fails on the first pixel that differs
pub fn verify_frame(frame: u16, pixels: &[u8]) -> Result<()> {
    let expected = reference(sample(frame));
    ensure!(
        pixels.len() == expected.len(),
        "frame {frame} has {} bytes",
        pixels.len()
    );
    let difference = pixels
        .chunks(CHANNELS)
        .zip(expected.chunks(CHANNELS))
        .position(|(found, expected)| found != expected);
    ensure!(
        difference.is_none(),
        "frame {frame} differs from its reference at pixel {}",
        difference.unwrap_or_default()
    );

    Ok(())
}

/// Function that draws a frame under the contract of one variant
pub trait Frames {
    /// Draws one frame through a free function that is never inlined
    fn draw(sample: u16, scene: &Scene, pixels: &mut Frame);
}

/// Frame workload of one variant
pub struct FrameWorkload<V>(PhantomData<V>);

/// Input and output storage of one worker
pub struct FrameState {
    scene: Box<Scene>,
    pixels: Box<Frame>,
    next: u16,
}

impl<V: Frames> Workload for FrameWorkload<V> {
    const OPERATIONS: u64 = PASS_FRAMES as u64;
    type State = FrameState;

    fn state() -> FrameState {
        FrameState {
            scene: Scene::load(),
            pixels: Box::new([0; FRAME_BYTES]),
            next: 0,
        }
    }

    fn once(state: &mut FrameState) {
        V::draw(sample(0), &state.scene, &mut state.pixels);
    }

    fn pass(state: &mut FrameState) -> u64 {
        let mut completed = 0;
        for frame in state.next..state.next + PASS_FRAMES {
            V::draw(
                black_box(sample(frame)),
                black_box(&state.scene),
                &mut state.pixels,
            );
            black_box(&mut state.pixels);
            completed += 1;
        }
        state.next = (state.next + PASS_FRAMES) % FRAMES;

        completed
    }

    fn verify(state: &mut FrameState) -> Result<()> {
        for frame in 0..FRAMES {
            // a dirty buffer shows whether a frame leaves any byte unwritten
            state.pixels.fill(0xee);
            V::draw(sample(frame), &state.scene, &mut state.pixels);
            verify_frame(frame, state.pixels.as_slice())?;
        }

        // the comparison itself must notice a single wrong pixel
        let pixel = usize::from(sample(7)) % PIXELS;
        state.pixels[pixel * CHANNELS] ^= 1;
        ensure!(
            verify_frame(FRAMES - 1, state.pixels.as_slice()).is_err(),
            "a changed pixel went unnoticed"
        );

        Ok(())
    }

    fn verify_last(state: &FrameState) -> Result<()> {
        let last = (state.next + FRAMES - 1) % FRAMES;
        verify_frame(last, state.pixels.as_slice())
    }
}
