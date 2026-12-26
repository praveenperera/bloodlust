//! Scene that paints into storage owned by its caller

/// Bytes per RGBA pixel
pub const CHANNELS: usize = 4;

/// Paints one pixel per texture byte, and leaves pixels without a texture byte alone
pub fn paint(sample: u8, texture: &[u8], pixels: &mut [u8]) {
    for (pixel, texel) in pixels.as_chunks_mut::<CHANNELS>().0.iter_mut().zip(texture) {
        pixel[0] = palette::shade(sample, *texel);
        pixel[1] = *texel;
        pixel[2] = sample;
        pixel[3] = u8::MAX;
    }
}
