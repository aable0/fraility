# Agent guide

Fraility is two audio plugins, Fraility Synth (instrument) and Fraility FX (effect), for VST3 and CLAP on Windows and Linux.
Both run one shared DSP engine: Dirt 1, Lush Reverb, Texture, Sculpt EQ, Dirt 2, Chop Sequencer, Mix Pocket.
Rust, built on nih-plug with an egui editor. Read `ARCHITECTURE.md` for the map of crates, data flow, state and tests.

## Commands

```sh
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
cargo xtask bundle -p fraility_synth -p fraility_fx --release          # -> target/bundled/
cargo run --release -p fraility_common --example render_presets        # -> target/demos/presets/*.wav
cargo run --release -p fraility_dsp --example render_demos             # -> target/demos/*.wav
cargo run -p fraility_synth --features standalone -- --backend dummy   # editor preview, also fraility_fx
```

Bundling several packages needs `-p` before each one.

**Definition of done.** CI runs these on every pull request and every push to `master`, and all three must pass:
`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.

## Hard rules

1. **Real-time safety.** Inside `process()` and any per-sample or per-block DSP method: no heap allocation (`Vec::push`, `String`, `Box::new`), no blocking locks (`Mutex`), no `unwrap()` or `panic!()`. A glitch or crash in the audio thread takes down the user's whole session.
2. **Allocate in `initialize()`.** Delay lines, reverb tanks and ring buffers are sized there from the host's sample rate and max block size. `fraility_dsp/tests/no_alloc.rs` fails otherwise.
3. **Guard feedback loops.** Every feedback path (reverb, Amp Sag, cross-mod, shimmer) is protected against NaN, infinity and denormals (`util::sanitize`, `util::flush_denormal`). One NaN in a loop silences the plugin until it is reloaded.
4. **Smooth continuous params.** Each stage smooths its own controls (nih-plug smoothing is not used), so automation never zippers. The one exception is the Chop Sequencer's Click / Smooth near 0 %, which clicks on purpose.
5. **IDs are permanent.** Never rename or remove a parameter `#[id]`, an enum variant `#[id]`, a persisted field key (`steps`, `ab`, `editor-state`, `ui-scale`), `CLAP_ID`, `VST3_CLASS_ID`, or a user preset file's `.fraility.json` suffix and `format`, `plugin`, `name` and `snapshot` keys. Renaming breaks users' saved projects, automation and presets. The full list is in `ARCHITECTURE.md`.
6. **Enums only grow at the end.** Never reorder or remove enum variants or `StepMode` codes. Saved A/B snapshots and pattern steps store them by position.
7. **DSP lives only in `fraility_dsp`.** Never duplicate DSP between `fraility_synth` and `fraility_fx`; both plugins must keep compiling from the shared crate. It keeps the two plugins sounding the same.
8. **Never regenerate saved-state fixtures.** Files under `tests/fixtures/` and the `STATE_010` constant in `migrate.rs` are saved state from released versions. If a test on them fails, the code broke old projects; fix the code, not the fixture.
9. **The repository is public.** Anyone can read what is pushed, and it stays in the history: files, commit messages, pull request text and CI logs. Never commit secrets, tokens, email addresses, or paths and names from your own machine. Write a placeholder (`/home/YOU/`) and keep the real value in an untracked file such as `~/.cargo/config.toml`. Working notes stay in the git-ignored `PROGRESS.md`, `SPEC.md` and `docs/`.

## Recipes

Follow the code if a step here no longer matches it, and fix this file in the same change.

**Add a wall parameter (both plugins)**
1. `fraility_dsp/src/params.rs`: add the field to the stage's struct with its default (and to `NEUTRAL` or `OFF` where the struct has one). Use it in the stage module, smoothed.
2. `fraility_common/src/wall.rs`: add a field with a new `#[id]` to `WallParams` (or `DirtGroup`). Its host default must equal the DSP default (`defaults_map_to_the_engine_defaults`). Map it in `engine_params()` and add a row to `targets()`. Add an `ids` constant if code outside the derive needs the ID.
3. Add the ID to the expected set in `param_ids_are_stable` (same file).
4. `fraility_common/src/migrate.rs`: add a `LEGACY_PARAMS` row with the value that reproduces the sound before the param existed (usually off).
5. `fraility_common/src/ab.rs`: bump `SNAPSHOT_VERSION` unless a change since the last release already did. Migration skips snapshots at the current version, so without a bump the A/B slots of older projects never get the legacy value. Add a test in `migrate.rs` for a snapshot at the previous version.
6. `fraility_common/src/gui/editor.rs`: add a control with a tooltip. The editor tests fail if any param is off screen or has no tooltip.
7. Decide whether `audible.rs` (dimming) and `mutate.rs` should know about it.

Synth-only or FX-only param: put it in the plugin's params struct in `lib.rs`, map it (`synth_params()` and `synth_targets()` in the synth, `engine_params()` in the FX), and list it in the plugin's ID test. Source controls are drawn in the plugin's `editor.rs`; a control that belongs in a wall panel goes through `EditorSpec` in `gui/editor.rs`, the way the FX passes `sc_amount` as `sidechain`. Steps 4 and 5 apply as well: add the `LEGACY_PARAMS` row (rows for params a plugin lacks are skipped) and bump `SNAPSHOT_VERSION`, since A/B snapshots hold every host param.

**Append an enum variant (a dirt circuit, a noise bed, a chop rate)**
1. `fraility_dsp/src/params.rs`: append the variant at the end, add it to `ALL`, handle it in the stage (`dirt.rs` or `texture/beds.rs`).
2. `fraility_common/src/wall.rs`: append the variant with a new `#[id]` and `#[name]` to the host enum (`AnalogChoice`, `BedChoice`, `RateChoice`) and to its `mirror!` line.
3. Add it to the lists in `mutate.rs` (`ANALOG`, `DIGITAL`, `BEDS`) and to the switch labels and tooltip in `gui/editor.rs`.
4. `migrate.rs`: add an `APPENDED_ENUMS` row (ID, variant count before the append, `before_snapshot` = the new version) and bump `ab::SNAPSHOT_VERSION`.
5. Add a test like `version_2_snapshots_keep_their_circuits`: a snapshot from the previous version keeps its variant.
6. `d1_analog`, `d2_analog` and `ch_rate` already have rows. Rows for one ID are applied in turn, each reading the value the previous one wrote, so a second row can shift what the first one converted. For those three, stop and ask for review with a test covering snapshots of every older version.

**Add a chop step mode.** All eight 3-bit codes are taken, so this is not a plain append. Ask for review before starting.
1. `params.rs`: append to `StepMode`, `ALL`, `code()` (next code 8), `from_code()` (it masks 3 bits; `Step::pack` already reserves bits 0-3), `next()`, `uses_ring()`.
2. `fraility_dsp/src/feed.rs`: `pack_tag` keeps the mode in bits 0-2 and clip intensity in bits 3-7; widen it.
3. `chop.rs`: the mode's gains and, if it plays from the ring, its head.
4. `gui/chop.rs` (colour, letter, name, tooltip, brush picker), `gui/scope.rs`, and `mutate.rs` `EVENTS` if Mutate should paint it.
5. Test that 0.2.0 `steps` still decode to the same modes.

**Add a factory preset**
1. `fraility_common/src/presets.rs`: write a voicing function next to the others, add a row to `FACTORY` (name, group, one-line `note`) and fix the array length and the count in the module comment.
2. `fraility_common/tests/presets.rs` asserts 18 presets and 6 per group. Change those numbers on purpose and say so in the PR. The test also needs loudness within 1.75 dB of the median and a sound distinct from every other preset.
3. Update the preset count in `README.md`.
4. Render the presets and write the listening note (see Workflow).

**Add latency between stages**
1. A stage's latency must be constant (Dirt keeps its oversampler running at drive 0 for this reason). Expose it as `latency()`.
2. `fraility_dsp/src/engine.rs`, `WallEngine::initialize`: add latency before the Chop Sequencer to `wall_latency`. That already feeds `chop.set_latency_offset` and the dry, drop, Sub and sidechain delays.
3. If it sits between the reverb input and the sequencer, add it to `chop.set_input_lead` too, so the Ring tail gate stays aligned.
4. Latency at or after the sequencer is not covered here: the Mix Pocket, the master dry/wet and the Sub join after it and are aligned by `wall_latency` only. Ask for review.
5. Update the pinned `assert_eq!(e.latency_samples(), 110)` test and the "about 2 ms" line in `README.md` if it changes.

## Workflow

- One small task per session. Branch from `master`, open a pull request, merge only when CI is green.
- Commit messages: `area: what changed`, for example `reverb: shimmer stays below 10 kHz`.
- Run `cargo check --workspace` and `cargo test --workspace` after any DSP or parameter change.
- A change to the sound needs `cargo run --release -p fraility_common --example render_presets`, and a note in the PR that tells the human which presets to listen to and what to listen for. No test can judge sound.
- When unsure about a feedback loop, migration or anything that touches saved projects, stop and ask for review.

## Releasing

1. Bump `version` under `[workspace.package]` in `Cargo.toml`. Run `cargo check` so `Cargo.lock` follows, and commit both.
2. In `CHANGELOG.md`, move the `[Unreleased]` entries into a new `[X.Y.Z] - YYYY-MM-DD` section.
3. Merge through a pull request, then tag `master`: `git tag vX.Y.Z && git push origin vX.Y.Z`. The tag must match the workspace version; the zip names come from the tag.
4. `.github/workflows/release.yml` tests, builds Linux and Windows, and drafts a release with both zips (plugins, LICENSE, README, third-party licences).
5. A human downloads both zips, tries them in a DAW and publishes the draft.

- A new dependency with a licence not yet in `accepted` in `about.toml` makes the Package job fail. Add the licence there after checking it is compatible with GPL-3.0-or-later.
- Building the Windows version from Linux needs machine-specific library paths in your own `~/.cargo/config.toml`; see the comment at the top of `.cargo/config.toml`. Build with `CARGO_TARGET_DIR=target/windows cargo xtask bundle -p fraility_synth -p fraility_fx --release --target x86_64-pc-windows-msvc`.

## Keep docs current

- A change to structure (a crate, module, stage, data flow or test group) updates `ARCHITECTURE.md`.
- A change users would notice adds a line under `[Unreleased]` in `CHANGELOG.md`.
- `README.md` is written in the owner's voice. Change only facts there (counts, latency), not the wording.
