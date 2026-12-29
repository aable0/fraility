//! Verifies that `WallEngine::process_block`, the `SynthSource` real-time
//! methods and the UI `FeedWriter::push` never touch the heap.
//!
//! Runs without the libtest harness (`harness = false` in Cargo.toml) so no
//! other thread can allocate while the counter is armed.

use fraility_dsp::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

struct CountingAlloc;

static ARMED: AtomicBool = AtomicBool::new(false);
static EVENTS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ARMED.load(Ordering::Relaxed) {
            EVENTS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if ARMED.load(Ordering::Relaxed) {
            EVENTS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if ARMED.load(Ordering::Relaxed) {
            EVENTS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

const ANALOG: [AnalogMode; 5] = AnalogMode::ALL;
const DIGITAL: [DigitalMode; 3] = [
    DigitalMode::HardClip,
    DigitalMode::Bitcrush,
    DigitalMode::SampleRateReduction,
];
const MODES: [StepMode; 8] = StepMode::ALL;

fn main() {
    const MAX_BLOCK: usize = 256;
    const SR: f32 = 48_000.0;
    let mut engine = WallEngine::new();
    engine.initialize(SR, MAX_BLOCK);
    let mut reverb = reverb::LushReverb::new();
    reverb.initialize(SR);
    let ui_feed = feed::UiFeed::new();
    let mut feed_writer = feed::FeedWriter::new(ui_feed.clone());
    feed_writer.initialize(SR);

    // Everything the armed region needs is built up front.
    let param_sets: Vec<EngineParams> = (0..24)
        .map(|i| {
            let mut p = EngineParams::default();
            p.dirt1.analog_mode = ANALOG[i % 5];
            p.dirt1.digital_mode = DIGITAL[(i / 3) % 3];
            p.dirt1.drive = (i % 5) as f32 / 4.0;
            p.dirt1.crush = (i % 4) as f32 / 3.0;
            p.dirt1.stereo_offset = i % 2 == 0;
            p.dirt2.analog_mode = ANALOG[(i + 1) % 5];
            p.dirt2.digital_mode = DIGITAL[(i + 2) % 3];
            p.dirt2.drive = 1.0;
            p.dirt2.crush = 0.7;
            p.reverb.freeze = i % 6 >= 3;
            p.reverb.sway = 1.0;
            p.reverb.size = (i % 7) as f32 / 6.0;
            p.reverb.shimmer = (i % 3) as f32 / 2.0;
            p.reverb.play_over = i % 4 != 0;
            p.reverb.follow = i % 8 >= 4;
            p.reverb.melt = (i % 3) as f32 / 2.0;
            p.sculpt.mid_gain_db = 18.0;
            p.sculpt.mid_freq_hz = 250.0 + 200.0 * i as f32;
            p.chop.smooth = (i % 3) as f32 / 2.0;
            p.chop.glide = (i % 4) as f32 / 3.0;
            p.chop.swing = (i % 3) as f32 * 0.3;
            p.chop.depth = if i % 5 == 1 { 0.5 } else { 1.0 };
            p.chop.tail = if i % 2 == 0 {
                ChopTail::Ring
            } else {
                ChopTail::Cut
            };
            p.chop.rate = [
                ChopRate::Sixteenth,
                ChopRate::ThirtySecond,
                ChopRate::Quarter,
                ChopRate::TwoBars,
            ][i % 4];
            p.chop.slot = PatternSlot::ALL[i % 4];
            for (s, pattern) in p.chop.patterns.iter_mut().enumerate() {
                for (k, step) in pattern.iter_mut().enumerate() {
                    *step = Step {
                        mode: MODES[(k + s + i) % 8],
                        level: ((k * 37 + i * 11) % 101) as u8,
                        division: ((k + i) % 8) as u8,
                        ratchet: ((k + s) % 4 + 1) as u8,
                        chance: if k % 3 == 0 { 50 } else { 100 },
                    };
                }
            }
            // Texture stage: every bed, on and off, with drift and grains.
            let a = |k: usize| ((i + k) % 4) as f32 / 3.0;
            p.texture = TextureParams {
                grain: a(0),
                grain_size: a(1),
                grain_density: a(2),
                grain_pitch: a(3),
                grain_reverse: a(1),
                wow: a(2),
                age: a(3),
                blur: a(1),
                noise: a(2),
                noise_bed: NoiseBed::ALL[i % 5],
                drift: a(3),
                drift_speed: a(0),
                ..TextureParams::OFF
            };
            p.pocket.active = i % 5 != 0;
            p.master_mix = if i % 4 == 0 { 0.5 } else { 1.0 };
            p
        })
        .collect();
    let block_sizes = [1usize, 7, 64, 255, 256, 257, 1_000];
    let mut left = vec![0.0_f32; 1_000];
    let mut right = vec![0.0_f32; 1_000];
    let tap = vec![0.1_f32; 1_000];
    let (mut follow_left, mut follow_right) = ([0.0_f32; 256], [0.0_f32; 256]);
    let mut seed = 0x1234_5678_u32;

    let mut synth = synth::SynthSource::new();
    synth.initialize(SR, MAX_BLOCK);
    let mut gate = follow::CueGate::default();
    gate.initialize(SR);
    let waves = [
        synth::Waveform::Saw,
        synth::Waveform::Square,
        synth::Waveform::Triangle,
        synth::Waveform::Sine,
    ];
    let noises = [
        synth::NoiseMode::White,
        synth::NoiseMode::StaticCrackle,
        synth::NoiseMode::HarshHiss,
    ];
    let synth_sets: Vec<synth::SynthParams> = (0..12)
        .map(|i| synth::SynthParams {
            osc1: synth::OscParams {
                waveform: waves[i % 4],
                octave: (i % 5) as i32 - 2,
            },
            osc2: synth::OscParams {
                waveform: waves[(i + 1) % 4],
                octave: -((i % 3) as i32),
            },
            unison_voices: (i % 7) as u32 + 1,
            cross_mod: (i % 3) as f32 / 2.0,
            noise_level: 0.5,
            noise_mode: noises[i % 3],
            release_ms: 5.0 + 40.0 * i as f32,
            sub_level: (i % 3) as f32 / 2.0,
            release_cap_ms: (i % 4 == 0).then_some(150.0),
            ..synth::SynthParams::default()
        })
        .collect();

    // Self-check: the counter must see a deliberate allocation.
    ARMED.store(true, Ordering::SeqCst);
    drop(std::hint::black_box(vec![1_u8; 16]));
    ARMED.store(false, Ordering::SeqCst);
    assert!(
        EVENTS.swap(0, Ordering::SeqCst) >= 1,
        "allocation counter is not working"
    );

    ARMED.store(true, Ordering::SeqCst);
    let mut pos = 0.0_f64;
    for round in 0..40 {
        for (i, params) in param_sets.iter().enumerate() {
            let n = block_sizes[(round + i) % block_sizes.len()];
            for (l, r) in left[..n].iter_mut().zip(right[..n].iter_mut()) {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                *l = (seed as f32 / u32::MAX as f32) * 2.0 - 1.0;
                *r = -*l;
            }
            let transport = if round % 3 == 0 {
                Transport::stopped(Some(90.0))
            } else {
                Transport::playing_at(128.0, pos)
            };
            let drop_tap = if i % 2 == 0 {
                Some((&tap[..n], &tap[..n]))
            } else {
                None
            };
            let report = engine.process_block(
                &mut left[..n],
                &mut right[..n],
                drop_tap,
                params,
                &transport,
            );
            feed_writer.push(&left[..n], &right[..n], &report);
            pos += n as f64 * 128.0 / 60.0 / SR as f64;
        }

        // Synth source: note on/off churn with more notes than voices, so
        // stealing, pending notes and releases all happen while armed.
        for (i, sp) in synth_sets.iter().enumerate() {
            let note = ((round * 7 + i * 5) % 96) as u8 + 12;
            synth.note_on(note, 0.8);
            synth.note_on(note.wrapping_add(4), 0.6);
            if i % 3 == 0 {
                synth.note_off(note);
            }
            if round % 10 == 9 && i == 0 {
                synth.all_notes_off();
            }
            // Pedal, bend, wheel and All Sound Off churn.
            synth.set_sustain((round + i) % 4 < 2);
            synth.pitch_bend(((round * 3 + i) % 11) as f32 / 10.0);
            synth.set_mod_wheel(((round + i) % 5) as f32 / 4.0);
            if round % 13 == 12 && i == 1 {
                synth.all_sound_off();
            }
            synth.set_params(sp);
            let n = block_sizes[(round + i) % block_sizes.len()].min(MAX_BLOCK);
            synth.render(0, n / 2);
            synth.render(n / 2, n);
            synth.mix_into(&mut left[..n], &mut right[..n]);
            let tap = synth.drop_tap(synth::DropSource::RawNoise, n);
            // The synth's sounding notes feed the Tuned bed.
            let inputs = BlockInputs {
                drop_tap: Some(tap),
                notes: HeldNotes::from_notes(synth.sounding_notes(), sp.osc1.octave),
                sub: Some(synth.sub_bus(n)),
                // The noise bus doubles as a sidechain.
                sidechain: Some(synth.noise_bus(n)),
                // Note cues, and in some rounds the onset detector; often
                // enough to start, hurry and drop chord changes.
                cues: if round % 4 == 3 {
                    follow::CueSource::Detect
                } else {
                    let mut cues = follow::ChordCues::NONE;
                    if gate.accept() {
                        cues.push(n / 2);
                    }
                    gate.advance(n);
                    follow::CueSource::Notes(cues)
                },
                recatch: round % 5 == 0 && i == 3,
            };
            let mut params = param_sets[i];
            params.texture = params.texture.with_mod_wheel(synth.mod_wheel());
            let report = engine.process_block_with(
                &mut left[..n],
                &mut right[..n],
                &inputs,
                &params,
                &Transport::playing_at(128.0, pos),
            );
            feed_writer.push(&left[..n], &right[..n], &report);
        }
    }
    // Follow with long chords, so that captures lock, melt and swap tanks:
    // the engine finds the hits itself, a bare reverb gets cues.
    let mut changes = 0;
    let mut p = param_sets[3];
    p.reverb.freeze = true;
    p.reverb.follow = true;
    p.reverb.melt = 0.2;
    let mut was_running = false;
    for block in 0..3_000 {
        let mut cues = follow::ChordCues::NONE;
        if block % 500 == 0 {
            cues.push(17);
        }
        let on = block % 500 < 300;
        for (i, (l, r)) in left[..256].iter_mut().zip(&mut right[..256]).enumerate() {
            let t = (block * 256 + i) as f32 / SR;
            *l = if on { 0.4 * (t * 880.0).fract() } else { 0.0 };
            *r = *l;
        }
        follow_left.copy_from_slice(&left[..256]);
        follow_right.copy_from_slice(&right[..256]);
        engine.process_block(
            &mut left[..256],
            &mut right[..256],
            None,
            &p,
            &Transport::stopped(None),
        );
        reverb.set_params(&p.reverb);
        reverb.process_block_cued(&mut follow_left, &mut follow_right, &cues);
        let running = reverb.live_layer_running();
        changes += usize::from(was_running && !running);
        was_running = running;
    }
    synth.reset();
    engine.reset();
    ARMED.store(false, Ordering::SeqCst);

    let events = EVENTS.load(Ordering::SeqCst);
    assert_eq!(events, 0, "process_block touched the heap {events} times");
    assert!(left.iter().chain(right.iter()).all(|v| v.is_finite()));
    assert!(changes >= 4, "only {changes} chord changes ran");
    assert!(ui_feed.heartbeat() >= 1_440, "feed writer did not publish");
    println!(
        "no_alloc: ok (0 heap events across 960 engine, 480 synth and 3000 Follow blocks, ui feed included)"
    );
}
