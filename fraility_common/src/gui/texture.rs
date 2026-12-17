//! Procedural RGB chroma-noise grain over the panels (SPEC §5).
//!
//! Small noise textures are baked once per editor open (three dot densities
//! × three shimmer frames), then tiled over each panel as one textured quad.
//! Both the dot density and the tint alpha grow with the Dirt 1/2 drive,
//! and the frames cycle slowly so the grain shimmers.

use super::theme::ACCENTS;
use nih_plug_egui::egui::{
    pos2, Color32, ColorImage, Context, Painter, Rect, TextureHandle, TextureOptions,
};

/// Texture edge in texels.
pub const GRAIN_SIZE: usize = 128;
/// Number of baked shimmer frames per density level.
pub const GRAIN_FRAMES: usize = 3;
/// Dot densities (fraction of lit texels), from low to high drive.
pub const GRAIN_DENSITIES: [f32; 3] = [0.06, 0.10, 0.16];
/// Screen pixels per texel (low-res "pixel" look).
pub const GRAIN_PIXEL: f32 = 2.0;
/// Seconds per grain frame.
pub const GRAIN_FRAME_SECS: f64 = 0.09;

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

/// Builds one grain frame: sparse accent-coloured dots on transparent,
/// `density` being the fraction of lit texels.
pub fn grain_image(seed: u32, density: f32) -> ColorImage {
    let mut img = ColorImage::new([GRAIN_SIZE, GRAIN_SIZE], Color32::TRANSPARENT);
    let mut rng = Rng::new(seed);
    for px in img.pixels.iter_mut() {
        if rng.unit() < density {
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

/// Bakes the grain textures (level-major: `level * GRAIN_FRAMES + frame`)
/// in the editor `build` callback.
pub fn bake(ctx: &Context) -> Vec<TextureHandle> {
    GRAIN_DENSITIES
        .iter()
        .enumerate()
        .flat_map(|(level, &density)| {
            (0..GRAIN_FRAMES).map(move |f| {
                let i = level * GRAIN_FRAMES + f;
                ctx.load_texture(
                    format!("fraility-grain-{i}"),
                    grain_image(0xF4A1_1700 + i as u32, density),
                    TextureOptions::NEAREST_REPEAT,
                )
            })
        })
        .collect()
}

/// Density level (index into [`GRAIN_DENSITIES`]) for an average drive.
pub fn grain_level(drive: f32) -> usize {
    let n = GRAIN_DENSITIES.len();
    ((drive.clamp(0.0, 1.0) * n as f32) as usize).min(n - 1)
}

/// Grain tint alpha (0..1) for an average Dirt drive (0..1).
pub fn grain_alpha(drive: f32) -> f32 {
    0.22 + 0.3 * drive.clamp(0.0, 1.0)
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
    let index = grain_level(drive) * GRAIN_FRAMES + grain_frame(time);
    let Some(tex) = textures.get(index) else {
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
        let a = grain_image(7, 0.08);
        let b = grain_image(7, 0.08);
        assert_eq!(a.pixels, b.pixels);
        assert_ne!(a.pixels, grain_image(8, 0.08).pixels);
        let lit = |img: &ColorImage| {
            img.pixels.iter().filter(|p| p.a() > 0).count() as f32 / img.pixels.len() as f32
        };
        for d in GRAIN_DENSITIES {
            let frac = lit(&grain_image(3, d));
            assert!((frac - d).abs() < 0.015, "density {frac} vs {d}");
        }
    }

    #[test]
    fn density_level_rises_with_drive() {
        assert_eq!(grain_level(0.0), 0);
        assert_eq!(grain_level(0.2), 0);
        assert_eq!(grain_level(0.5), 1);
        assert_eq!(grain_level(0.9), 2);
        assert_eq!(grain_level(1.0), 2);
        assert_eq!(grain_level(f32::NAN), 0);
    }

    #[test]
    fn alpha_rises_with_drive() {
        assert!(grain_alpha(0.0) < grain_alpha(0.5));
        assert!(grain_alpha(0.5) < grain_alpha(1.0));
        assert_eq!(grain_alpha(3.0), grain_alpha(1.0));
        assert!(grain_alpha(1.0) <= 0.55);
        // Visible at the default drive (Dirt 1 30 %, Dirt 2 20 %).
        assert!(grain_alpha(0.25) >= 0.25);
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
