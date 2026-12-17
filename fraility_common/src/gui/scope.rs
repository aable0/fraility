//! The top-bar stereo waveform / dither scope.
//!
//! Each display column is a quantized min/max run of 2 px "pixels" (L in
//! cyan on the upper lane, R in magenta on the lower). The per-column tag
//! from the audio feed drives the fracture:
//! - clipping: RGB channel split plus scattered accent pixels
//! - Stutter: trailing railing-white ghosts
//! - Drop: amber/acid dither banding
//! - Dead Silence: sparse grey static on the centre line

use super::texture::{hash, Rng};
use super::theme::{ACCENTS, ACID, AMBER, CYAN, MAGENTA, RAILING, WELL};
use fraility_dsp::feed::{Column, CLIP_MAX};
use fraility_dsp::StepMode;
use nih_plug_egui::egui::{pos2, vec2, Color32, Mesh, Painter, Rect, Shape, Stroke, StrokeKind};

/// Size of one scope "pixel".
pub const PX: f32 = 2.0;
/// Ring columns read per frame.
pub const SCOPE_READ: usize = 360;

/// Merges ring columns into `display` columns (min of mins, max of maxes,
/// the most "eventful" mode, the highest clip).
pub fn merge_columns(cols: &[Column], display: usize, out: &mut Vec<Column>) {
    out.clear();
    if display == 0 || cols.is_empty() {
        return;
    }
    for d in 0..display {
        let a = d * cols.len() / display;
        let b = ((d + 1) * cols.len() / display).max(a + 1).min(cols.len());
        let mut m = Column {
            min: [f32::INFINITY; 2],
            max: [f32::NEG_INFINITY; 2],
            mode: StepMode::FullWall,
            clip: 0,
        };
        for c in cols.get(a..b).unwrap_or(&[]) {
            for ch in 0..2 {
                m.min[ch] = m.min[ch].min(c.min[ch]);
                m.max[ch] = m.max[ch].max(c.max[ch]);
            }
            if mode_rank(c.mode) > mode_rank(m.mode) {
                m.mode = c.mode;
            }
            m.clip = m.clip.max(c.clip);
        }
        if !m.min[0].is_finite() {
            m = Column::default();
        }
        out.push(m);
    }
}

fn mode_rank(mode: StepMode) -> u8 {
    match mode {
        StepMode::FullWall => 0,
        StepMode::Swell => 1,
        StepMode::Drop => 2,
        StepMode::Smear => 3,
        StepMode::Reverse => 4,
        StepMode::TapeStop => 5,
        StepMode::Stutter => 6,
        StepMode::DeadSilence => 7,
    }
}

/// Quantizes a y coordinate down to the pixel grid.
fn snap(y: f32) -> f32 {
    (y / PX).floor() * PX
}

/// Fracture strength 0..1 for a column.
pub fn fracture(col: &Column) -> f32 {
    let clip = f32::from(col.clip) / f32::from(CLIP_MAX);
    let mode = match col.mode {
        StepMode::FullWall | StepMode::Swell => 0.0,
        StepMode::Drop => 0.35,
        StepMode::Smear => 0.3,
        StepMode::Reverse | StepMode::TapeStop => 0.4,
        StepMode::Stutter => 0.5,
        StepMode::DeadSilence => 0.25,
    };
    clip.max(mode).clamp(0.0, 1.0)
}

fn px(mesh: &mut Mesh, x: f32, y: f32, color: Color32) {
    mesh.add_colored_rect(Rect::from_min_size(pos2(x, y), vec2(PX, PX)), color);
}

/// Paints the scope into `rect` from merged display columns.
pub fn paint_scope(painter: &Painter, rect: Rect, cols: &[Column], frame: u64) {
    painter.rect_filled(rect, 0.0, WELL);
    let lane_h = rect.height() / 2.0;
    let mut mesh = Mesh::default();
    let tick = (frame / 2) as u32;

    for ch in 0..2 {
        let cy = rect.top() + lane_h * (ch as f32 + 0.5);
        painter.line_segment(
            [pos2(rect.left(), cy), pos2(rect.right(), cy)],
            Stroke::new(1.0_f32, Color32::from_gray(0x33)),
        );
    }

    for (xi, col) in cols.iter().enumerate() {
        let x = rect.left() + xi as f32 * PX;
        if x + PX > rect.right() {
            break;
        }
        let mut rng = Rng::new(hash(xi as u32) ^ tick.wrapping_mul(0x9E37_79B9));
        let t_clip = f32::from(col.clip) / f32::from(CLIP_MAX);
        // Heavily fractured columns jump sideways by a pixel.
        let f = fracture(col);
        let x = if f > 0.45 && rng.unit() < f {
            let dx = (rng.below(3) as f32 - 1.0) * PX;
            (x + dx).clamp(rect.left(), rect.right() - PX)
        } else {
            x
        };

        for ch in 0..2 {
            let top = rect.top() + lane_h * ch as f32;
            let cy = top + lane_h * 0.5;
            let scale = lane_h * 0.5 - 1.0;
            let lo = snap(cy - col.max[ch].clamp(-1.0, 1.0) * scale).max(snap(top));
            let hi = snap(cy - col.min[ch].clamp(-1.0, 1.0) * scale).min(snap(top + lane_h - PX));
            let base = if ch == 0 { CYAN } else { MAGENTA };

            if col.mode == StepMode::DeadSilence {
                if rng.unit() < 0.3 {
                    let g = 0x50 + rng.below(0x60) as u8;
                    let dy = (rng.below(5) as f32 - 2.0) * PX;
                    px(&mut mesh, x, snap(cy) + dy, Color32::from_gray(g));
                }
                continue;
            }

            let mut y = lo;
            let mut k = 0u32;
            while y <= hi {
                let mut c = base;
                if col.mode == StepMode::Drop {
                    c = if k
                        .wrapping_add(tick)
                        .wrapping_add(xi as u32)
                        .is_multiple_of(2)
                    {
                        AMBER
                    } else {
                        ACID
                    };
                }
                // Checker dither inside long runs.
                if hi - lo > 2.0 * PX && !k.wrapping_add(xi as u32).is_multiple_of(2) {
                    c = c.gamma_multiply(0.55);
                }
                px(&mut mesh, x, y, c);
                y += PX;
                k += 1;
            }

            if col.mode == StepMode::Stutter {
                for g in 1..=2 {
                    let gx = x + g as f32 * 2.0 * PX;
                    if gx + PX <= rect.right() {
                        let a = 0.35 / g as f32;
                        px(&mut mesh, gx, lo, RAILING.gamma_multiply(a));
                        px(&mut mesh, gx, hi, RAILING.gamma_multiply(a));
                    }
                }
            }

            if t_clip > 0.15 {
                // RGB channel split.
                let k = snap(PX + 5.0 * t_clip).max(PX);
                let red = Color32::from_rgb(0xFF, 0x30, 0x40).gamma_multiply(0.7);
                let blue = Color32::from_rgb(0x30, 0x70, 0xFF).gamma_multiply(0.7);
                for (dx, c) in [(-k, red), (k, blue)] {
                    let sx = x + dx;
                    if sx >= rect.left() && sx + PX <= rect.right() {
                        px(&mut mesh, sx, lo, c);
                        px(&mut mesh, sx, hi, c);
                    }
                }
            }
            if t_clip > 0.0 {
                // Scatter grows with the square of the intensity.
                let n = (t_clip * t_clip * 10.0).round() as u32;
                for _ in 0..n {
                    let sx = snap(x + (rng.unit() - 0.5) * 24.0 * t_clip);
                    let sy = snap(top + rng.unit() * (lane_h - PX));
                    if sx >= rect.left() && sx + PX <= rect.right() {
                        let c = ACCENTS[rng.below(ACCENTS.len() as u32) as usize];
                        px(&mut mesh, sx, sy, c);
                    }
                }
            }
        }
    }

    painter.add(Shape::mesh(mesh));
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0_f32, RAILING), StrokeKind::Inside);
}

/// Vertical peak LED for one channel, `peak` linear. Magenta above −1 dBFS.
pub fn paint_peak(painter: &Painter, rect: Rect, peak: f32) {
    painter.rect_filled(rect, 0.0, WELL);
    let db = 20.0 * peak.max(1e-6).log10();
    let t = ((db + 48.0) / 48.0).clamp(0.0, 1.0);
    if t > 0.0 {
        let fill = Rect::from_min_max(
            pos2(
                rect.left() + 1.0,
                rect.bottom() - 1.0 - (rect.height() - 2.0) * t,
            ),
            pos2(rect.right() - 1.0, rect.bottom() - 1.0),
        );
        let color = if db > -1.0 { MAGENTA } else { RAILING };
        painter.rect_filled(fill, 0.0, color);
    }
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0_f32, RAILING), StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(v: f32, mode: StepMode, clip: u8) -> Column {
        Column {
            min: [-v; 2],
            max: [v; 2],
            mode,
            clip,
        }
    }

    #[test]
    fn merge_keeps_extremes_and_events() {
        let cols = [
            col(0.1, StepMode::FullWall, 0),
            col(0.8, StepMode::Stutter, 3),
            col(0.2, StepMode::FullWall, 0),
            col(0.3, StepMode::Drop, 0),
        ];
        let mut out = Vec::new();
        merge_columns(&cols, 2, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].max[0], 0.8);
        assert_eq!(out[0].min[1], -0.8);
        assert_eq!(out[0].mode, StepMode::Stutter);
        assert_eq!(out[0].clip, 3);
        assert_eq!(out[1].mode, StepMode::Drop);
        // More display columns than input repeats, never panics.
        merge_columns(&cols, 9, &mut out);
        assert_eq!(out.len(), 9);
        merge_columns(&[], 9, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn fracture_tracks_clip_and_mode() {
        assert_eq!(fracture(&col(0.5, StepMode::FullWall, 0)), 0.0);
        assert_eq!(fracture(&col(0.5, StepMode::FullWall, CLIP_MAX)), 1.0);
        assert!(fracture(&col(0.5, StepMode::Stutter, 0)) > 0.0);
        assert!(fracture(&col(0.0, StepMode::DeadSilence, 0)) > 0.0);
    }
}
