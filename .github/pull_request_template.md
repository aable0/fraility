## What changed

<!-- One or two sentences. Link the issue if there is one. -->

## Checklist

- [ ] `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass
- [ ] No parameter ID, enum variant ID, enum order, persisted key, `CLAP_ID` or `VST3_CLASS_ID` changed
- [ ] No file under `tests/fixtures/` was regenerated or edited
- [ ] `CHANGELOG.md` updated under `[Unreleased]` if users would notice
- [ ] `ARCHITECTURE.md` updated if the structure changed
- [ ] If the sound changed: presets rendered with `cargo run --release -p fraility_common --example render_presets`, and the note below says what to listen to

## What to listen to

<!-- Only if the sound changed: which presets or settings, and what should sound different. Write "No sound change" otherwise. -->
