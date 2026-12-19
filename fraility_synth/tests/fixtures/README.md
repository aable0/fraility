# Saved-project fixtures

`state-<version>.json` is exactly what a real user's project contains for this
plugin when it was saved with that released version (nih-plug's state JSON).
`expected-<version>.json` is what that project must load as: every
parameter's plain value (enums by variant id), every step of the four
patterns, both A/B slots, the window scale and the order of every enum's
variants (hand-checked against the 0.2.0 source). `tests/saved_state.rs` checks
them.

- Never regenerate or edit these files to make a test pass. A failure means a
  change would alter or break users' saved projects: undo the change, or add
  a migration in `fraility_common/src/migrate.rs`.
- When a new version is released, add a new pair next to the old ones (run
  the ignored `generate_fixture_once_for_a_new_release` test once; it refuses
  to overwrite), add a test for it, and keep the old tests.
