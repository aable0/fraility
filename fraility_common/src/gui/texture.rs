//! Procedural RGB chroma-noise grain over the panels (SPEC §5).
//!
//! A few small noise textures are baked once per editor open, then tiled
//! over each panel as a single textured quad. The tint alpha grows with the
//! Dirt 1/2 drive, and the textures cycle slowly so the grain shimmers.

use super::theme::ACCENTS;
use nih_plug_egui::egui::{
    pos2, Color32, ColorImage, Context, Painter, Rect, TextureHandle, TextureOptions,
};

/// Texture edge in texels.
pub const GRAIN_SIZE: usize = 128;
/// Number of baked frames.
pub const GRAIN_FRAMES: usize = 3;
/// Screen pixels per texel (low-res "pixel" look).
pub const GRAIN_PIXEL: f32 = 2.0;
/// Seconds per grain frame.
pub const GRAIN_FRAME_SECS: f64 = 0.09;
/// Fraction of texels that carry a dot.
const DENSITY: f32 = 0.07;

/// xorshift32 hash/RNG: deterministic, no dependency.
#[derive(Debug, Clone, Copy)]
pub struct Rng(u32);

impl Rng {
    pub fn new(seed: u32) -> Self {
        Self(hash(seed) | 1)
    }

    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    /// Uniform in `0.0..1.0`.
    pub fn unit(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 / (1u32 << 24) as f32
    }

    /// Uniform in `0..n` (`n > 0`).
    pub fn below(&mut self, n: u32) -> u32 {
        self.next_u32() % n.max(1)
    }
}

/// A 32-bit integer hash (lowbias32).
pub fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    x
}

/// Builds one grain frame: sparse accent-coloured dots on transparent.
pub fn grain_image(seed: u32) -> ColorImage {
    let mut img = ColorImage::new([GRAIN_SIZE, GRAIN_SIZE], Color32::TRANSPARENT);
    let mut rng = Rng::new(seed);
    for px in img.pixels.iter_mut() {
        if rng.unit() < DENSITY {
            let base = ACCENTS[rng.below(ACCENTS.len() as u32) as usize];
            // Vary the brightness a little; textures are premultiplied
            // with alpha 255, so plain RGB is fine.
            let k = 0.6 + 0.4 * rng.unit();
            *px = Color32::from_rgb(
                (f32::from(base.r()) * k) as u8,
                (f32::from(base.g()) * k) as u8,
                (f32::from(base.b()) * k) as u8,
            );
        }
    }
    img
}

/// Bakes the grain frames into GPU textures (editor `build` callback).
pub fn bake(ctx: &Context) -> Vec<TextureHandle> {
    (0..GRAIN_FRAMES)
        .map(|i| {
            ctx.load_texture(
                format!("fraility-grain-{i}"),
                grain_image(0xF4A1_1700 + i as u32),
                TextureOptions::NEAREST_REPEAT,
            )
        })
        .collect()
}

/// Grain tint alpha (0..1) for an average Dirt drive (0..1).
pub fn grain_alpha(drive: f32) -> f32 {
    0.05 + 0.25 * drive.clamp(0.0, 1.0)
}

/// Which baked frame to show at `time` seconds.
pub fn grain_frame(time: f64) -> usize {
    ((time.max(0.0) / GRAIN_FRAME_SECS) as usize) % GRAIN_FRAMES
}

/// Tiles one grain frame over `rect`. `salt` offsets the pattern so panels
/// don't repeat each other.
pub fn paint_grain(
    painter: &Painter,
    textures: &[TextureHandle],
    rect: Rect,
    drive: f32,
    time: f64,
    salt: u32,
) {
    let Some(tex) = textures.get(grain_frame(time)) else {
        return;
    };
    let span = GRAIN_SIZE as f32 * GRAIN_PIXEL;
    let h = hash(salt);
    let u0 = (h & 0xFF) as f32 / 256.0;
    let v0 = ((h >> 8) & 0xFF) as f32 / 256.0;
    let uv = Rect::from_min_max(
        pos2(u0, v0),
        pos2(u0 + rect.width() / span, v0 + rect.height() / span),
    );
    painter.image(
        tex.id(),
        rect,
        uv,
        Color32::WHITE.gamma_multiply(grain_alpha(drive)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grain_is_sparse_deterministic_and_accented() {
        let a = grain_image(7);
        let b = grain_image(7);
        assert_eq!(a.pixels, b.pixels);
        assert_ne!(a.pixels, grain_image(8).pixels);
        let lit = a.pixels.iter().filter(|p| p.a() > 0).count();
        let frac = lit as f32 / a.pixels.len() as f32;
        assert!((0.04..0.10).contains(&frac), "density {frac}");
    }

    #[test]
    fn alpha_rises_with_drive() {
        assert!(grain_alpha(0.0) < grain_alpha(0.5));
        assert!(grain_alpha(0.5) < grain_alpha(1.0));
        assert_eq!(grain_alpha(3.0), grain_alpha(1.0));
        assert!(grain_alpha(1.0) <= 0.31);
    }

    #[test]
    fn frames_cycle() {
        assert_eq!(grain_frame(0.0), 0);
        assert_eq!(grain_frame(GRAIN_FRAME_SECS * 1.5), 1);
        assert_eq!(grain_frame(GRAIN_FRAME_SECS * 3.5), 0);
        let mut r = Rng::new(1);
        assert!((0..1000).all(|_| r.unit() < 1.0));
    }
}
