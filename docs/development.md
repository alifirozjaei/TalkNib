# Development

## Prerequisites

* Rust 1.88 or newer (tested with 1.100.1 Homebrew and 1.101.0 rustup).
* macOS: Xcode command line tools (CoreAudio/AppKit/CoreGraphics frameworks).
* Windows: MSVC build tools (for the Win32 backend and `native-tls`/SChannel).
* Optional for fixture generation: macOS `say` and `ffmpeg`.

## Desktop app (Milestone 1)

The Tauri app lives in `apps/desktop`. Its Rust crate embeds the built frontend
(`apps/desktop/dist`), so build the frontend once before running workspace-wide
Cargo commands from a clean checkout:

```sh
cd apps/desktop
npm install
npm run build          # tsc --noEmit && vite build
npm run tauri dev      # dev: Vite on :1420 + desktop window
npm run tauri build -- --bundles app   # release .app bundle (macOS)
cd ../..
```

Use `TALKNIB_DATA_DIR=/tmp/talknib-dev` to run the app against an isolated data
directory (its `config.toml`, models, logs and database live there).

The Tauri shell is split into `src-tauri/src/app.rs` (state, snapshot types,
engine loading, session/hotkey/download helpers), `commands.rs` (Tauri commands,
all `#[tauri::command(async)]`) and `lib.rs` (builder, tray, window lifecycle).
The frontend in `src/` mirrors the snapshot types in `src/types.ts` and calls
the Rust commands through `src/api.ts`.

## Build and test

```sh
cargo build --workspace          # requires apps/desktop/dist (see above)
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo deny check
```

On Linux without GTK/WebKit development packages, exclude the desktop crate:
`cargo test --workspace --exclude talknib-desktop`.

Compile-check the Windows backend from macOS/Linux (needs a Rust toolchain with
the `x86_64-pc-windows-msvc` target):

```sh
cargo check --workspace --target x86_64-pc-windows-msvc
```

## Prototype CLI

`talknib-proto` is the Milestone 0 validation tool. It is not part of the
shipped product.

```sh
cargo build --release -p talknib-proto
alias vp=./target/release/talknib-proto

vp --data-dir /tmp/talknib-dev models        # list catalog + states
vp --data-dir /tmp/talknib-dev install tinyasr-en-fa
vp --data-dir /tmp/talknib-dev verify tinyasr-en-fa
vp --data-dir /tmp/talknib-dev storage
vp --data-dir /tmp/talknib-dev devices
vp --data-dir /tmp/talknib-dev transcribe tests/fixtures/speech_en_hello.wav \
    --model-id tinyasr-en-fa --lang en --mode final   # or --mode live
vp --data-dir /tmp/talknib-dev inject --text "Hello" --delay-secs 3 --expect-app TextEdit
vp --data-dir /tmp/talknib-dev listen --model-id tinyasr-en-fa --lang en \
    --source mic --seconds 6 --delay-secs 3 --inject clipboard
vp --data-dir /tmp/talknib-dev listen --model-id tinyasr-en-fa --lang en \
    --source wav:tests/fixtures/speech_en_hello.wav --delay-secs 2 --inject clipboard
```

`--data-dir` (or `TALKNIB_DATA_DIR`) keeps runs isolated from the real user
data directory.

## Regenerating the model manifest

```sh
python3 scripts/generate-model-manifest.py
```

The script reads the pinned HuggingFace revision, LFS SHA-256 checksums, file
sizes, gzip ISIZE trailers (installed sizes) and language variants from
`checkpoints/float32/<pack>/config.json`. Commit the regenerated
`resources/model-manifest/manifest.json`.

## Dependencies

Dependencies are declared in the workspace `Cargo.toml` under
`[workspace.dependencies]` and referenced with `workspace = true`.

* `tinyasr` is pinned with `=0.1.0` on purpose: the upstream git `main` made
  breaking API changes after 0.1.0 was published, so moving to a newer engine
  version is a deliberate adapter change.
* Platform-specific dependencies are declared under
  `[target.'cfg(target_os = "…")'.dependencies]`.
* `ureq` uses `native-tls` (no CMake/aws-lc build requirement).

## Code style

* `cargo fmt` defaults; `clippy -- -D warnings` clean.
* Comments explain **why**, not what.
* Errors are typed (`thiserror`) and never silently ignored.
* No blocking work on a UI thread; audio callbacks never block or allocate
  unbounded memory.
* Every important behaviour gets a test (see `docs/testing.md`).

## Platform code

* macOS-specific code lives in `crates/talknib-injection/src/macos.rs` (and
  later other `macos` modules) behind `#[cfg(target_os = "macos")]`.
* Windows-specific code lives in `crates/talknib-injection/src/windows.rs`
  behind `#[cfg(target_os = "windows")]`.
* Shared interfaces must stay free of platform types (see `PlatformTarget`).

## Adding a new ASR engine

1. Create `crates/talknib-asr-<name>` depending on `talknib-asr`.
2. Implement `AsrEngine` with typed errors and event delivery on the provided
   channel; keep all engine-specific types inside the crate.
3. Add adapter unit tests and env-gated real-model tests with synthetic audio.
4. Extend the manifest schema if engine-specific artifacts are needed.
5. Document it in `docs/architecture.md` and add its license and attribution to
   the distribution notices.
