//! Host that loads a texture, samples a clock and draws frames without touching the heap

use std::{env, error::Error, fs, io, path::Path};

use bl::{Counting, contract, prepare_counting};
use mimalloc::MiMalloc;

#[global_allocator]
static HEAP: Counting<MiMalloc> = Counting::new(MiMalloc);

const PIXELS: usize = 4;
const FRAME_BYTES: usize = PIXELS * scene::CHANNELS;

/// Source of the integer sample that a frame is drawn for
trait Clock {
    fn sample(&self) -> u8;
}

/// Clock that always shows the same sample
struct Fixed(u8);

impl Clock for Fixed {
    fn sample(&self) -> u8 {
        self.0
    }
}

#[contract(effects(fs))]
fn load_texture(path: &Path) -> io::Result<Vec<u8>> {
    fs::read(path)
}

#[contract(effects(), no_alloc(runtime))]
fn draw(sample: u8, texture: &[u8], pixels: &mut [u8; FRAME_BYTES]) {
    scene::paint(sample, texture, pixels);
}

#[contract(effects(), no_alloc(runtime))]
fn draw_at(clock: &Fixed, texture: &[u8], pixels: &mut [u8; FRAME_BYTES]) {
    draw(clock.sample(), texture, pixels);
}

fn main() -> Result<(), Box<dyn Error>> {
    prepare_counting()?;

    let texture = match env::args_os().nth(1) {
        Some(path) => load_texture(Path::new(&path))?,
        None => include_bytes!("../assets/texture.bin").to_vec(),
    };
    let mut pixels = [0; FRAME_BYTES];
    for sample in [0, 2, 255] {
        draw_at(&Fixed(sample), &texture, &mut pixels);
        println!("{sample} {pixels:?}");
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{env, path::Path};

    use bl::prepare_counting;

    use super::{FRAME_BYTES, Fixed, draw, draw_at, load_texture};

    /// Written out by hand for the texture 55 0f f0 01, not computed by the renderer
    const EXPECTED: [(u8, [u8; FRAME_BYTES]); 3] = [
        (
            0,
            [
                0x55, 0x55, 0, 255, 0x0f, 0x0f, 0, 255, 0xf0, 0xf0, 0, 255, 0x01, 0x01, 0, 255,
            ],
        ),
        (
            2,
            [
                0x57, 0x55, 2, 255, 0x0d, 0x0f, 2, 255, 0xf2, 0xf0, 2, 255, 0x03, 0x01, 2, 255,
            ],
        ),
        (
            255,
            [
                0xaa, 0x55, 255, 255, 0xf0, 0x0f, 255, 255, 0x0f, 0xf0, 255, 255, 0xfe, 0x01, 255,
                255,
            ],
        ),
    ];

    fn texture() -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/texture.bin");
        load_texture(&path).unwrap()
    }

    // also holds with every `inject-*` feature, because these samples skip the hidden branch
    #[test]
    fn frames_match_in_any_order() {
        prepare_counting().unwrap();
        let texture = texture();
        // drawing over a dirty buffer shows whether a frame depends on the one before it
        let mut pixels = [0xee; FRAME_BYTES];
        for (sample, expected) in EXPECTED.iter().chain(EXPECTED.iter().rev()) {
            draw(*sample, &texture, &mut pixels);
            assert_eq!(pixels, *expected, "sample {sample}");
        }
    }

    #[test]
    fn a_fake_clock_selects_the_frame() {
        prepare_counting().unwrap();
        let mut pixels = [0; FRAME_BYTES];
        draw_at(&Fixed(2), &texture(), &mut pixels);
        assert_eq!(pixels, EXPECTED[1].1);
    }

    #[cfg(feature = "inject-alloc")]
    #[test]
    #[should_panic(expected = "bloodlust: contract budget exceeded in `frame_renderer::draw`")]
    fn the_hidden_allocation_fails_once_its_branch_runs() {
        prepare_counting().unwrap();
        let mut pixels = [0; FRAME_BYTES];
        // 200 is the sample that takes the hidden branch
        draw(200, &texture(), &mut pixels);
    }
}
