//! Color helpers without any contract of their own

/// Sample that reaches the operations hidden by the `inject-*` features
pub const HIDDEN_SAMPLE: u8 = 200;

/// Mixes a texture byte with the sample
#[inline(never)]
pub fn shade(sample: u8, texel: u8) -> u8 {
    #[cfg(feature = "inject-fs")]
    if sample == HIDDEN_SAMPLE {
        return std::fs::read("palette.bin").map_or(0, |bytes| bytes.len() as u8);
    }

    #[cfg(feature = "inject-clock")]
    if sample == HIDDEN_SAMPLE {
        return std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs() as u8);
    }

    #[cfg(feature = "inject-alloc")]
    if sample == HIDDEN_SAMPLE {
        return std::hint::black_box(vec![sample; 64])[0];
    }

    sample ^ texel
}
