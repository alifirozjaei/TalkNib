# Contributing to VoxType

Thanks for helping build VoxType. Please read this short guide before opening a
pull request.

## Ground rules

* The project is licensed under **GPL-3.0-or-later**. By contributing you agree
  that your contributions are licensed under the same terms.
* Be respectful; see [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md).
* Report security issues privately through GitHub's private vulnerability
  reporting, not in public issues.

## Development workflow

1. Open an issue (or comment on an existing one) before starting non-trivial
   work, so the approach can be agreed on first.
2. Keep each pull request to **one change**. Do not refactor unrelated code.
3. Inspect the existing code before changing it. Do not invent APIs for external
   crates; read their documentation or source.
4. Add tests for every important behaviour you introduce or fix. Unit tests must
   not require a microphone, network access or installed models.
5. Update documentation when you change architecture, data formats or platform
   behaviour.

## Before opening a pull request

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

If you touched the ASR adapter, also run the real-model tests as described in
[`docs/testing.md`](docs/testing.md).

## Dependencies and licenses

* New dependencies need a clear justification in the pull request. Prefer the
  standard library and existing dependencies.
* **Every** new dependency must be license-compatible with
  `GPL-3.0-or-later` and must not add telemetry, cloud requirements or unsafe
  surprises. `deny.toml` lists the allowed licenses; CI runs `cargo deny check`.
* Never add cloud dependencies to the core application.
* Do not add Electron.
* Do not duplicate tinyasr functionality inside VoxType.

## Platform code

* Keep platform-specific code isolated in the relevant module/crate behind the
  shared interface (for example `voxtype-injection`).
* Do not claim support for a platform or an application you have not actually
  tested. Record what was tested in [`docs/platform-support.md`](docs/platform-support.md).

## Privacy rules

* No telemetry by default. No mandatory network access except model downloads
  from the configured catalog.
* Never log transcript content, raw audio or secrets.
* Model downloads must be HTTPS, pinned to the manifest revision and verified
  by SHA-256 before installation.

## Commit messages

Short imperative subjects (`audio: handle device disconnection`) and a body that
explains **why** when it is not obvious.
