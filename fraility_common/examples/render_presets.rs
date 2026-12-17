//! Renders every factory preset through a fresh synth (an A minor add9
//! chord held for 6 s, 8 s in all, 100 BPM) into `target/demos/presets/`
//! as 16-bit stereo WAVs.
//!
//! `cargo run --release -p fraility_common --example render_presets`

use fraility_common::presets::{render, FACTORY};
use std::fs;
use std::io::Write;
use std::path::Path;

const SR: f32 = 48_000.0;

fn write_wav(path: &Path, l: &[f32], r: &[f32]) -> std::io::Result<()> {
    let data_len = (l.len() * 4) as u32;
    let mut b = Vec::with_capacity(44 + data_len as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16_u32.to_le_bytes());
    b.extend_from_slice(&1_u16.to_le_bytes());
    b.extend_from_slice(&2_u16.to_le_bytes());
    b.extend_from_slice(&(SR as u32).to_le_bytes());
    b.extend_from_slice(&(SR as u32 * 4).to_le_bytes());
    b.extend_from_slice(&4_u16.to_le_bytes());
    b.extend_from_slice(&16_u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for (a, c) in l.iter().zip(r) {
        for v in [a, c] {
            let s = (v.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
            b.extend_from_slice(&s.to_le_bytes());
        }
    }
    fs::File::create(path)?.write_all(&b)
}

fn main() -> std::process::ExitCode {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/demos/presets");
    if let Err(e) = fs::create_dir_all(&dir) {
        eprintln!("cannot create {}: {e}", dir.display());
        return std::process::ExitCode::FAILURE;
    }
    for (i, p) in FACTORY.iter().enumerate() {
        let (l, r) = render(&(p.voicing)(), 8.0, 6.0, SR);
        let ms = l.iter().chain(&r).map(|v| v * v).sum::<f32>() / (2 * l.len()) as f32;
        let file = format!(
            "{:02}_{}_{}.wav",
            i + 1,
            p.group.name().to_lowercase(),
            p.name.to_lowercase().replace(' ', "_")
        );
        if let Err(e) = write_wav(&dir.join(&file), &l, &r) {
            eprintln!("{file}: {e}");
            return std::process::ExitCode::FAILURE;
        }
        println!(
            "{file:42} {:6.1} dB RMS  {}",
            10.0 * ms.max(1e-12).log10(),
            p.note
        );
    }
    std::process::ExitCode::SUCCESS
}
