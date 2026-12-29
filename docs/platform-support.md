# Platform Support

Support is measured per operating system and per injection method. Nothing in
this document is a claim about an application that has not been tested.

Legend: ✅ validated · 🟡 implemented, compile-checked or partially validated ·
⬜ not implemented yet.

## Summary (Milestone 2)

| Area | macOS 27 (arm64) | Windows 11 | Linux |
|---|---|---|---|
| Audio capture (cpal) | ✅ two devices | ✅ WASAPI | ⬜ Phase 3 |
| Audio device enumeration | ✅ | ✅ Realtek microphone array | ⬜ |
| tinyasr final recognition | ✅ | ✅ English fixture | ⬜ |
| tinyasr live recognition | ✅ | ✅ English fixture | ⬜ |
| Model download / install / verify | ✅ | 🟡 compile-checked | ⬜ |
| Global hotkeys (toggle) | ✅ synthetic ⌘⇧Space starts/stops a session | ✅ custom toggle | ⬜ |
| Native Unicode injection | ✅ TextEdit | ✅ Notepad, English | ⬜ |
| Clipboard paste + restore | ✅ TextEdit | 🟡 compile-checked, untested | 🟡 X11 plain text |
| `replace_owned_text` | ❌ unsupported | ❌ unsupported | ⬜ |
| Session manager (final typing) | ✅ unit-tested + app hotkey flow | 🟡 compile-checked | 🟡 core crates |
| Tray + close-to-background | ✅ | 🟡 compile-checked | 🟡 core crates |
| Desktop UI (Dashboard/Models/Settings) | ✅ renders and drives installs/settings | 🟡 compile-checked | 🟡 Debian 12 X11 |
| Live typing (commit-only insertion) | ✅ TextEdit + TTS-through-mic E2E | ✅ Notepad + fixture | 🟡 core crates |
| Pause / resume / cancel | ✅ session tests + UI wiring | 🟡 compile-checked | 🟡 core crates |
| Floating widget (non-focus-stealing) | ✅ shown/auto-hidden during live E2E, focus stayed in TextEdit | 🟡 compile-checked | ⬜ |
| Push-to-talk / widget button clicks | ⬜ not manually clicked; drag untested | ⬜ | ⬜ |
| Installers / signing | ⬜ Milestone 4 (`.app` bundle build verified) | ⬜ Milestone 4 | 🟡 unsigned DEB and RPM |

## macOS

### Validated in Milestone 0 (macOS 27.2.1, Apple M3)

**Audio (`cpal 0.18.2`, CoreAudio)**

* Enumeration: `QCY-T19` (Bluetooth, default, 16 kHz mono) and
  `MacBook Air Microphone` (48 kHz mono). Both captured successfully:
  * built-in microphone: 32 084 samples (2.00 s at 16 kHz output) captured in a
    2.0 s window from 48 kHz input, 0 dropped chunks (resampling path);
  * default Bluetooth device: 22 080 samples (1.38 s) captured in a 1.5 s
    window from 16 kHz input, 0 dropped chunks (pass-through path).
* The microphone input in the validation environment was silent (−91 dB mean),
  so **live speech through a physical microphone was not validated**; speech
  recognition was validated with synthetic WAV fixtures instead.
* One initial capture on the built-in microphone reported a CoreAudio
  processor-overload (`Xrun`) right at the first permission use; every later
  capture was clean. The capture pipeline reports such events as
  `AudioEvent::Disconnected` and stops cleanly.

**Text injection (`talknib-injection`, macOS backend)**

Test target: TextEdit (plain text document), driven through AppleScript to
activate and read back the content.

| Test | Result |
|---|---|
| Clipboard method, `Hello TalkNib — سلام دنیا! 😀` | ✅ inserted verbatim (28 chars, RTL Persian, em dash, emoji); clipboard sentinel restored |
| Native Unicode typing, `abc\ndef\tghi 😀 سلام` | ✅ inserted verbatim after adding 12 ms pauses between events |
| Target check (`require_same_target`) | ✅ refuses when captured app is no longer frontmost |
| Permissions | ✅ `AXIsProcessTrusted` and `CGPreflightPostEventAccess` granted |
| Full E2E WAV → tinyasr final → TextEdit (clipboard) | ✅ final text inserted once, clipboard restored |
| Full E2E WAV → tinyasr live → TextEdit (clipboard) | ✅ final text inserted once |

Native typing details and limitations:

* Text is sent in batches of at most 16 UTF-16 code units (`CGEventKeyboardSetUnicodeString`)
  with a 12 ms pause between batches. Without the pause, characters after a
  Return key were dropped by TextEdit.
* Control characters (`\n`, `\t`) inside the Unicode payload caused TextEdit to
  drop the whole batch; they are therefore sent as real Return/Tab key events.
* Only TextEdit has been tested so far. Safari, Chrome, Firefox, VS Code,
  Telegram and Notes remain to be tested (Milestone 2/4 matrix).

`Auto` uses the clipboard path first on macOS (best Unicode/RTL/multi-line
compatibility) and falls back to native typing if the clipboard cannot be used.

**Known macOS issues / open points**

* Clipboard restoration waits `paste_settle_ms` (default 150 ms) before
  restoring. An application that reads the pasteboard later than that could
  paste the restored (old) clipboard content; this needs per-app testing and
  possibly a longer default in Milestone 2.
* `replace_owned_text` is unsupported.
* System audio permission prompts belong to the responsible application bundle
  (the Tauri app in Milestone 1).

## Windows

The Windows backend was compile-checked with
`cargo check --workspace --target x86_64-pc-windows-msvc` (Rust 1.101).

On Windows 11 x64, WASAPI listed a Realtek microphone array (48 kHz stereo).
Before the fix, a buffer discontinuity stopped capture after 21 ms. Both the
system default and explicit device selection now deliver at least two seconds
of 16 kHz mono audio in consecutive 100 ms chunks. This checks audio delivery.

The Windows desktop app loaded the English/Persian model and started and
stopped a live session with a global shortcut. The physical microphone delivered
very low levels during speaker playback. Transcription accuracy through this
microphone still needs a spoken test.

All seven real-model tests passed with the installed model, including live
partial updates, final transcription and cancellation. A separate test build
fed synthetic fixture samples into the capture callback at device speed. In two
consecutive live sessions, Notepad received the same 83 characters shown on the
dashboard before stopping, with no duplicate insertion on stop. The fixture
input exists only in the temporary test build.

To repeat the test, connect a default microphone and allow desktop apps to
access it under **Settings → Privacy & security → Microphone**. Run from the
repository root. The test discards the samples in memory.

```sh
cargo test --locked -p talknib-audio wasapi_default_and_selected_microphone -- --ignored
```

Implemented:

* `SendInput` with `KEYEVENTF_UNICODE` for native Unicode typing (UTF-16 code
  units, `VK_RETURN`/`VK_TAB` for control characters, partial-send handling,
  zero accepted events reported as an error — e.g. UIPI blocking injection into
  an elevated window).
* Clipboard fallback: `CF_UNICODETEXT`, Ctrl+V, snapshot of all HGLOBAL-backed
  clipboard formats, restore only if `GetClipboardSequenceNumber` is unchanged.
  GDI-handle formats (bitmaps, metafiles, palettes) cannot be preserved with
  `GlobalLock`; the report carries a warning when the clipboard held such
  formats.
* Foreground window capture and focus verification (`GetForegroundWindow`).

Untested on hardware (must be verified in Phase 1):

* Notepad, Microsoft Word, Chrome, Firefox, VS Code, Telegram Desktop.
* UIPI/elevated targets, clipboard held by another process (open retries), RTL
  and surrogate-pair input in real controls, high-DPI/multi-monitor.
* USB and Bluetooth microphones, hot unplug and switching between devices.

## Linux x86-64

Install the **DEB** on Debian 12 or later and compatible Ubuntu systems with
WebKitGTK 4.1. Use the **RPM** on Fedora or compatible distributions with
WebKitGTK 4.1, GTK 3, OpenSSL 3, Ayatana AppIndicator, xdotool and xsel.
Repository availability varies, especially on Enterprise Linux. Use the
desktop launcher or run `talknib-desktop` as a regular user.

```sh
sudo apt install ./talknib_0.1.1_amd64.deb
# On an RPM distribution instead
sudo dnf install ./talknib-0.1.1-1.x86_64.rpm
```

* **X11** — Select Automatic or Clipboard and focus a text field in a
  window that supports Ctrl+V. The backend checks the active window again
  before paste. With restoration enabled, it attempts to restore prior plain
  text if the clipboard still contains the dictated text. Rich formats and
  images cannot be restored. Clipboard managers may retain pasted text.
* **Wayland** — Start and stop recording on Dashboard. Copy the last
  transcript manually. Automatic insertion and system shortcuts across
  native Wayland apps are unavailable. Tray visibility depends on the desktop.
* **Verification** — Debian 12 multiarch VM on Apple Silicon, x86-64 via
  Rosetta, Xvfb and Openbox. APT installed the DEB, dpkg verified its files,
  and the app opened. An X11 text field received mixed English and Persian
  with a zero-width non-joiner, and the previous clipboard text was restored.
  DNF resolved and installed the RPM and its dependencies in a Fedora 43
  installroot. RPM file and dependency verification passed, and the Fedora
  loader resolved the program libraries. The RPM executable displayed the
  Dashboard using Debian runtime libraries. In the Fedora installroot GTK
  stopped at its sandboxed SVG loader under emulation. A full Fedora desktop,
  Enterprise Linux, physical microphone and native Wayland remain untested.

### Rebuild both installers

On an x86-64 Debian 12 build host with Rust, Node.js, a C/C++ toolchain,
pkg-config, dpkg-deb, rpmbuild, file, desktop-file-utils and development
headers for GTK 3, WebKitGTK 4.1, Ayatana AppIndicator, OpenSSL, ALSA and
libxdo, run these commands from the repository root.

```sh
npm --prefix apps/desktop ci
npm --prefix apps/desktop run build
cargo build --locked --release -p talknib-desktop --features tauri/custom-protocol
bash packaging/linux/package.sh
```

The script also accepts the path to a cross-built x86-64 Linux executable.
Installers and SHA256SUMS are written under `target/release/bundle/linux/`.
