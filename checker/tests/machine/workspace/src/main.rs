//! Executable half of the program
#![forbid(unsafe_code)]

use std::hint::black_box;

mod private {
    use std::hint::black_box;

    #[entry]
    #[inline(always)]
    pub fn header(n: u16) -> u16 {
        engine::end(n).wrapping_mul(3)
    }

    pub struct Mixer(pub u8);

    impl Mixer {
        #[entry]
        pub fn mix(&self, n: u8) -> u8 {
            let local = [u64::from(n); 4];
            engine::leaf(n) ^ black_box(&local)[2] as u8 ^ self.0
        }
    }
}

fn main() {
    println!(
        "{} {}",
        private::header(black_box(1)),
        private::Mixer(2).mix(black_box(5))
    );
}
