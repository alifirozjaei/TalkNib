## What changed

<!-- One paragraph. Link the issue if there is one. -->

## Why

<!-- The cause or motivation. Not just the symptom. -->

## How it was tested

<!-- Commands run, platforms/devices/apps tested. Say explicitly what was NOT tested. -->

- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] `cargo deny check` (if dependencies changed)
- [ ] `npm --prefix apps/desktop run build` (if the frontend changed)
- [ ] Docs updated (architecture / testing / platform-support) when relevant

## Platform notes

<!-- Windows / macOS / Linux specifics, permissions, untested paths. -->
