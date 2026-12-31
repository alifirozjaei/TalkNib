<div align="center">

<img src="apps/desktop/public/talknib.png" alt="TalkNib" width="96" />

# TalkNib

**Speak anywhere. Type everywhere. No cloud required.**

**Website** · [English](https://talknib.github.io/) · [فارسی](https://talknib.github.io/fa/)

[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-59d9bf?style=flat-square)](LICENSE)
![Platforms](https://img.shields.io/badge/platforms-macOS%20%C2%B7%20Windows%20%C2%B7%20Linux-2f3a40?style=flat-square)
![Stack](https://img.shields.io/badge/stack-Rust%20%C2%B7%20Tauri%202%20%C2%B7%20React%20%C2%B7%20TypeScript-2f3a40?style=flat-square)

TalkNib types what you say into the focused text field. You can also speak
in one language and type in another. Speech recognition and translation run
on your computer after you download the required models.

</div>

![TalkNib dashboard on macOS with Dictate selected, translation off, and Persian to English available](docs/screenshots/app.png)

## Choose what gets typed

Open **Dashboard → Output mode** before you start recording.

| Mode | What appears in the text field | When |
| --- | --- | --- |
| **Dictate** | Your words in the original language | After you stop recording |
| **Live typing** | Confirmed words in the original language | As you speak |
| **Translate** | The translation in your chosen language | After you stop recording |

For example, if you see **Translation off** next to **Persian → English**,
speaking Persian still produces Persian text. Select **Translate** and check
for **Translation on** to type in English. [Set up a language pair](#offline-translation).

## Download TalkNib

[Get the latest release](https://github.com/alifirozjaei/TalkNib/releases/latest)

| Platform | Download |
| --- | --- |
| macOS (Apple silicon) | Open the DMG and drag TalkNib into Applications. |
| Windows (x64) | Run the setup EXE or use the MSI installer. |
| Linux (x86-64) | Install the DEB on Debian/Ubuntu or the RPM on Fedora. |

The installers are unsigned. On macOS, grant Microphone and Accessibility
permissions to TalkNib. Linux supports automatic paste on X11 and manual copy
on Wayland.

If you used VoxType 0.1.0, quit it first. To reuse downloaded models and
settings, rename the old data folder from `VoxType` to `TalkNib` (Linux:
`voxtype` to `talknib`) before first launch. If both folders exist, keep
both and set `TALKNIB_DATA_DIR` to the folder you want to use.
See [data locations](#configuration-and-data).

## Why TalkNib

- **Local by design.** Recognition runs entirely on your machine with
  [tinyasr](https://github.com/dkaraush/tinyasr) quantized INT4 models (about
  30–38 MiB per language pack; 75 languages across 38 packs). Audio never
  leaves the device. No account, no telemetry, no background inference.
- **Types where you are.** Native Unicode typing and a clipboard fallback that
  saves and restores your clipboard when it is still safe to do so. TalkNib
  keeps running in the tray while its window is minimized or hidden.
- **Offline translation.** Choose a spoken language and a target language.
  TalkNib applies your dictionary to the transcript, translates it locally
  and inserts only the translation. You can switch back to dictation without
  removing the downloaded files.
- **A widget that stays out of the way.** A small floating overlay shows state,
  live preview and microphone level. It never takes keyboard focus and hides
  itself when the session ends.
- **Verified models.** Every model in the catalog is pinned to a release
  revision, checksummed with SHA-256, downloaded over HTTPS and installed
  atomically. A failed download never corrupts an installed model.

## Live typing and the floating widget

<p align="center">
  <img src="docs/screenshots/widget.png" alt="TalkNib floating widget while recording live: listening state, elapsed time, language and model, live transcript preview, pause / stop / cancel buttons and an input level meter" width="84%" />
</p>

Select **Dashboard → Live typing** and TalkNib inserts
speech while you are still talking:

- **Only committed words are inserted**, exactly once and in order. Uncommitted
  words appear dimmed in the preview and are never typed.
- **Nothing is rewritten.** TalkNib never selects, deletes or edits text in the
  target application, so earlier text — yours or TalkNib's — stays intact.
  Cancelling stops future insertions; words already committed remain in place.
- **Full control at a glance.** Pause and resume (paused audio is not sent to
  the recognizer), stop to finish, or cancel. An input level meter shows
  whether the microphone is actually receiving audio.
- **Never steals focus.** The widget is a separate borderless, transparent,
  always-on-top, non-focusable window; you can drag it anywhere. It appears
  when recording starts and hides itself shortly after the session ends.
  Disable it in Settings if you prefer.

## Features

### Recognition

- Final typing with tinyasr's full-context second pass.
- Live typing with streaming partials and commit-only insertion.
- Automatic language selection among a model's languages or a fixed language
  from Settings.
- English and Persian packs, including mixed English/Persian text with
  automatic content direction and zero-width non-joiner support.
- Microphone selection, resampling to 16 kHz mono, bounded audio buffers,
  microphone-level metering and clear device-disconnection handling.

### Text insertion

- **macOS:** native Unicode typing via CoreGraphics events; clipboard paste
  (⌘V) with snapshot/restore of every pasteboard item. Requires Accessibility
  permission.
- **Windows:** `SendInput` Unicode typing and a Win32 clipboard fallback that
  restores HGLOBAL-backed clipboard formats when the clipboard is unchanged.
- **Linux (X11):** clipboard paste with active-window verification and plain-text
  clipboard restoration. Native Wayland apps use manual copy mode.
- Target application is captured when recording starts and verified before
  insertion; TalkNib refuses to type into a different application.
- Start dictation from the shortcut in any app, or from the Dashboard button,
  which hides TalkNib so the previous application regains focus.

### Models

- Built-in catalog of 38 TinyASR language packs covering 75 languages and
  variants — from single-language models such as Persian (`tinyasr-fa`) or
  Japanese to multi-language packs such as English + Persian (`tinyasr-en-fa`).
- Verified, resumable downloads with progress, pause, resume, cancel, retry,
  integrity verification and storage usage. Shared resources are tracked
  separately from language packs: the Silero VAD model is installed once and
  reused by every installed model.
- The active model is protected from deletion. Loading is lazy and switching
  models never interrupts an active recording.

### Shortcuts

- Configurable global shortcuts with a capture-based editor, conflict
  detection, reserved-key checks and safe re-registration:
  **toggle dictation**, **push to talk** (hold), pause/resume, cancel, finish
  transcription, show main window, show/hide widget.
- App-local shortcuts for switching final/live mode, copying the last
  transcript and navigating between pages.
- Default toggle shortcut: `CommandOrControl+Shift+Space` (⌘⇧Space on macOS,
  Ctrl+Shift+Space on Windows/Linux).

### Dictionary and history

- **Dictionary:** exact-word replacements applied after **Final typing**
  (case-sensitive), editable in the Dictionary page and stored locally in
  `config.toml`.
- **History:** opt-in for the current run only. Up to 20 recent results are
  kept in memory, searchable and copyable; disabling History clears the list.
  Nothing is written to disk.

### Offline translation

To speak Persian and type English, follow these steps:

1. In **Models**, install and activate a recognition model that supports Persian,
   such as **English + Persian**.
2. Open **Models → Translation**. Set **I speak** to **Persian** and
   **Type in** to **English**.
3. Review the download size and select **Download & turn on**. If all files
   are already installed, select **Turn on translation**.
4. Check the direction on the Dashboard. Focus a text field, press your
   dictation shortcut, speak, then press it again to insert the English text.

The first translation pair needs about 45 MiB in addition to the speech model. The engine is shared between
pairs. You only need the input and output files for the direction you use.
Choose **Change languages** to switch directions. If TalkNib cannot infer a
pair, it opens setup before downloading files.

Translation uses the complete transcript, so it runs after recording stops.
If translation fails, you can recover the original text from the Dashboard.
Select **Turn off** to return to dictation and keep the downloaded packs.
Choosing **Live typing** also disables translation. Use **Manage individual files** to install or remove individual language files.
Choose
**Verify and repair translation packs** in Settings to check damaged files.

### Privacy

- No accounts, no cloud dependency, no telemetry, no automatic uploads.
- Raw audio is never saved. Logs contain state names and errors, never
  transcript content.
- Model downloads use pinned HTTPS URLs. **About → Check for updates** queries
  GitHub for the latest stable release on demand. Version comparison runs locally.
- Clipboard contents are restored when unchanged, never logged and never
  stored.

## How it works

```text
global shortcut / Dashboard
        │
        ▼
  Session manager ──► target app captured + verified
        │
        ▼
  talknib-audio (cpal → mono f32 → rubato → 16 kHz, bounded queues)
        │
        ▼
  talknib-asr-tiny (tinyasr 0.1.0: streaming session + full-context pass)
        │  Partial · Commit · Replace · Language · Finished
        ▼
  talknib-session (final typing / live typing, pause, cancel, previews)
        │
        ▼
  Dictate / Translate: dictionary → optional translation via tinytranslate
  Live typing: committed words pass through directly
        │
        ▼
  talknib-injection (macOS · Windows · Linux) ──► focused text field
```

The Rust core owns audio capture, recognition, session lifecycle, model
management, settings and text insertion. The React frontend only renders
snapshots and sends commands; it never touches audio or model files. The ASR
engine sits behind an engine-independent trait (`talknib-asr`), and
`talknib-asr-tiny` is the only crate that depends on tinyasr.

## Build from source

Building requires **Rust 1.88+** and **Node.js 22+** with npm. Platform
prerequisites:

- **macOS:** Xcode command line tools (CoreAudio, AppKit, CoreGraphics
  frameworks are used directly).
- **Windows:** MSVC build tools and WebView2 (included with Windows 11).
- **Linux:** GTK 3, WebKitGTK 4.1, ALSA and the usual Tauri build dependencies.

```sh
git clone https://github.com/alifirozjaei/TalkNib.git
cd TalkNib/apps/desktop
npm ci
npm run tauri dev          # development build with hot reload
```

Build a release bundle for the host platform:

```sh
npm run tauri build        # e.g. TalkNib.app on macOS, installers on Windows
```

To keep experiments away from your real configuration, run against an isolated
data directory:

```sh
TALKNIB_DATA_DIR="$HOME/.local/share/talknib-dev" npm run tauri dev
```

### Linux packages (x86-64)

A packaging script builds **DEB and RPM** packages from a Linux release binary:

```sh
npm --prefix apps/desktop ci
npm --prefix apps/desktop run build
cargo build --locked --release -p talknib-desktop --features tauri/custom-protocol
bash packaging/linux/package.sh
```

Installers are written to `target/release/bundle/linux/` and installed with
`sudo apt install ./talknib_0.2.1_amd64.deb` or
`sudo dnf install ./talknib-0.2.1-1.x86_64.rpm`. See
[docs/platform-support.md](docs/platform-support.md#linux-x86-64) for Linux
requirements, X11 paste and Wayland copy mode.

## Getting started

1. Open **Models**, pick a language pack (for example *English + Persian*) and
   install it. The first installed model becomes active automatically.
2. Grant the permissions the Dashboard asks for: **Microphone**, and on macOS
   **Accessibility** (System Settings → Privacy & Security → Accessibility) so
   TalkNib can detect the target app and type into it.
3. Choose **Dictate** on the Dashboard. Focus a text field in another app and press
   **⌘⇧Space** (macOS) or **Ctrl+Shift+Space** (Windows/Linux), speak, and
   press the shortcut again. The transcript is inserted into the field you were
   in.
4. Make TalkNib yours in **Settings**: typing mode, language, microphone,
   insertion method, clipboard restoration, floating widget, permissions and
   storage. **Shortcuts** lets you record new key bindings; **Dictionary**
   applies word replacements before final insertion or translation.

Closing the window hides TalkNib to the tray; the shortcut keeps working.
Quit from the tray menu.

## Configuration and data

TalkNib stores everything locally under:

| Platform | Data directory |
| --- | --- |
| macOS | `~/Library/Application Support/TalkNib/` |
| Windows | `%APPDATA%/TalkNib/` |
| Linux | `$XDG_DATA_HOME/talknib/` (or `~/.local/share/talknib/`) |

```text
TalkNib/
├── config.toml          settings (models, language, shortcuts, dictionary, …)
├── models/
│   ├── asr/<model-id>/  installed recognizers (model.tzf + install marker)
│   ├── shared/          Silero VAD and optional shared resources
│   └── downloads/       resumable .part downloads (temporary)
├── logs/
├── cache/
└── database/
```

Set `TALKNIB_DATA_DIR` to relocate the data directory for the current process.
`config.toml` is human-readable TOML; the Settings, Shortcuts and Dictionary
pages are the recommended way to edit it.

## Platform support

TalkNib targets macOS and Windows first. Linux x86-64 support is limited.
A green check means the feature is available on that platform. The notes below
describe the scope of hands-on testing.

| Area | macOS | Windows | Linux x86-64 |
| --- | --- | --- | --- |
| Audio capture and device selection | ✅ validated | ✅ WASAPI, default and selected mic | 🟡 core crates |
| Final and live recognition (tinyasr) | ✅ validated | ✅ real model, English fixtures | 🟡 core crates |
| Native Unicode typing | ✅ TextEdit | ✅ Notepad, English | — |
| Clipboard paste + restore | ✅ TextEdit | ✅ Win32 clipboard fallback | ✅ X11 plain text (Debian 12 VM) |
| Floating widget + input meter | ✅ validated | ✅ widget and input meter | ⬜ |
| Global shortcuts (toggle, push-to-talk) | ✅ | ✅ toggle and push-to-talk | ⚠️ X11 only; Wayland manual mode |
| Dictionary and history | ✅ | ✅ dictionary and session history | 🟡 |
| Packages | `.app` / `.dmg` | ✅ EXE / MSI (unsigned) | ✅ DEB / RPM (unsigned) |

Windows 0.1.2 keeps microphone capture running across WASAPI buffer gaps,
cleans up recognition sessions and fixes live typing in Notepad.

- On Windows 11, TalkNib detected a Realtek microphone array and captured
  audio using both the system default and the saved device ID. To repeat the
  [microphone test](docs/platform-support.md#windows), run
  `cargo test --locked -p talknib-audio wasapi_default_and_selected_microphone -- --ignored`.
- On Windows, the desktop app loaded the English/Persian model. Live typing
  into Notepad was checked with synthetic English speech supplied to a test
  build. See the [Windows validation notes](docs/platform-support.md#windows).
- Windows clipboard restoration, the widget and meter, push-to-talk, dictionary
  and history still need hands-on testing. The Windows CI job checks the build,
  runs automated tests and packages both installers.
- On native Wayland, automatic insertion and global shortcuts are unavailable;
  start/stop from the Dashboard and copy the transcript manually. Tray support
  depends on the desktop.
- The interface is currently in English. Persian transcription, mixed
  direction text and ZWNJ input are supported.
- See [docs/platform-support.md](docs/platform-support.md) for the full
  compatibility matrix and known limitations.

## Repository layout

```text
apps/
  desktop/                     Tauri 2 desktop application
    src/                       React + TypeScript UI (pages, widget, shortcuts, styles)
    src-tauri/                 Rust shell: state, commands, tray, hotkeys, widget window
  proto/                       Milestone 0 validation CLI (development tool)
crates/
  talknib-core/                data directory layout
  talknib-audio/               cpal capture, bounded queues, rubato resampling
  talknib-asr/                 engine-independent ASR interface (trait, events, errors)
  talknib-asr-tiny/            tinyasr adapter (the only crate that uses tinyasr)
  talknib-session/             session manager, final/live typing, input levels
  talknib-model-manager/       manifest, verified downloads, installation, storage
  talknib-injection/           macOS, Windows and Linux text injection backends
  talknib-settings/            config.toml model, validation, atomic save
resources/model-manifest/      versioned model catalog (generated from a pinned release)
packaging/linux/               DEB and RPM packaging script
licenses/                      third-party license texts
tests/fixtures/                synthetic speech WAV fixtures
scripts/                       model manifest generator
docs/                          architecture, development, models, platform, privacy, testing
```

## Development

```sh
npm --prefix apps/desktop run build     # type check + production frontend build
cargo test --workspace                  # 88 unit and integration tests, no network or microphone
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo deny check                        # advisories, bans, licenses, sources
```

The default test suite needs no microphone, network connection or installed
models. Tests against a real TinyASR model and speech fixtures run when
`TALKNIB_TEST_DATA_DIR` points to a data directory with `tinyasr-en-fa`
installed; see [docs/testing.md](docs/testing.md). The frontend lives in
`apps/desktop` and embeds its built assets when the Rust shell is compiled with
the `tauri/custom-protocol` feature (handled by `npm run tauri build`).

## Documentation

- [Architecture](docs/architecture.md) — crates, threading, session model, IPC
  and widget design.
- [Development](docs/development.md) — setup, build, test and the prototype CLI.
- [Model management](docs/model-management.md) — manifest format, verification,
  installation states and storage layout.
- [Platform support](docs/platform-support.md) — what was validated where, and
  known limitations.
- [Privacy](docs/privacy.md) — data handling, network connections, permissions
  and clipboard behaviour.
- [Testing](docs/testing.md) — test suites, synthetic fixtures and manual
  validation notes.

## License and acknowledgements

The optional [TinyTranslate engine and packs](https://github.com/dkaraush/tinytranslate/tree/7a5531ca12c0712394664dd7dc9f94d888c9a6c5)
by dkaraush use the [Apache 2.0 license](vendor/tinytranslate/LICENSE).
The engine source is vendored separately from the downloadable model files.

TalkNib is free software licensed under the **GNU General Public License v3.0
or later** (`GPL-3.0-or-later`). See [LICENSE](LICENSE).

- [tinyasr](https://github.com/dkaraush/tinyasr) by dkaraush — speech recognition
  engine and quantized models, GPL-3.0-or-later. Models are trained primarily
  on [YODAS v3](https://huggingface.co/datasets/espnet/yodas3) (ESPnet,
  [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/)); the Uzbek model
  was built with [kotib.ai](https://kotib.ai/).
- [Silero VAD](https://github.com/snakers4/silero-vad) — voice activity
  detection, MIT; license text in
  [`licenses/silero-vad-LICENSE.txt`](licenses/silero-vad-LICENSE.txt).
- Built with Rust, [Tauri 2](https://tauri.app), React, TypeScript, Tailwind
  CSS, [Lucide](https://lucide.dev) icons, [cpal](https://github.com/RustAudio/cpal),
  [rubato](https://github.com/HEnquist/rubato) and other open-source crates;
  see `Cargo.lock` and `apps/desktop/package-lock.json` for the full list.
