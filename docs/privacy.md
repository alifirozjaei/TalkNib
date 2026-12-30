# Privacy

TalkNib's core promise is: **Speak anywhere. Type everywhere. No cloud required.**
This document describes what data the application handles and the rules that
keep it private.

## Principles

1. **Local processing by default.** Speech recognition runs on the user's
   machine with local tinyasr models. No audio and no transcript leaves the
   device unless the user explicitly configures a future optional integration.
2. **No accounts, no cloud, no telemetry.** TalkNib never asks for an account
   and sends no analytics, crash reports or usage data by default.
3. **Minimal network traffic.** The app downloads models from pinned HTTPS URLs
   and checks for updates only when requested in About.
4. **No raw audio retention by default.** Audio lives in memory only for the
   duration of a recording session. It is never written to disk unless the user
   explicitly saves a recording in a development tool.
5. **No transcript content in logs.** Logs contain event names, durations, error
   messages and byte counts — never recognized text, dictated content, or raw
   audio.
6. **History is opt-in for each run.** The last result stays available in memory.
   Enabling History keeps up to 20 subsequent results in the main window's memory.
   Disabling History clears that list. Closing to the tray keeps the app running.
   Quitting discards the list and the last result.
7. **Secrets are never stored in plain configuration.** If a future feature needs
   a credential it must use the operating system's credential store.

## What is stored on disk

| Location | Content | When |
|---|---|---|
| `<data>/models/asr/<id>/model.tzf` | Downloaded model files | After the user installs a model |
| `<data>/models/shared/*` | Shared resources (VAD, paragraphing, language ID) | After the user installs a model or resource |
| `<data>/models/asr/<id>/.talknib-installed.json` | Install marker: ids, hashes, sizes, timestamp | With every install |
| `<data>/models/downloads/*.part` | Partial downloads (temporary) | While a download is paused/incomplete; removed after install or cancel |
| `<data>/config.toml` | Settings: active model, language, shortcut bindings, plain-text dictionary entries, microphone, insertion method, clipboard restore, settle delay | When the user changes settings |

Data directories:

* macOS: `~/Library/Application Support/TalkNib/`
* Windows: `%APPDATA%/TalkNib/`
* Linux: `$XDG_DATA_HOME/talknib/`

`TALKNIB_DATA_DIR` overrides the location for the current process.

## Network connections

| Destination | Purpose | Data sent | Trigger |
|---|---|---|---|
| `huggingface.co/TelegramMessenger/TinyASR/resolve/<revision>/models/...` | Model and shared-resource downloads | Standard HTTPS request for the file (no user identifiers beyond normal network metadata) | User installs/resumes a model |
| api.github.com | Latest stable TalkNib release | Standard HTTPS request metadata. The installed version, recordings and transcripts stay local. | User clicks **Check for updates** in About |
| raw.githubusercontent.com | TinyTranslate model packs | Language pack filenames and HTTPS request metadata | User installs a direction in Models, saves a new language pair, or requests repair |

Downloads are SHA-256 verified; content that does not match the manifest is
discarded and never installed. URLs are pinned to a fixed revision and must be
HTTPS (except loopback addresses used by tests).

## OS permissions

* **Microphone** (macOS/Windows): requested by the operating system when the
  app first captures audio. Used only while recording is active; no continuous
  capture.
* **Accessibility / event posting** (macOS): needed to send synthetic input and
  to detect the frontmost application for target capture. Used only when
  inserting text or capturing the target.
* TalkNib works without these permissions to the extent possible (e.g. the UI
  and model manager work without microphone or accessibility access).

## Clipboard handling

The clipboard fallback temporarily writes dictated text to the system
clipboard, sends the paste shortcut, waits a configurable settle time, and then
restores the previous clipboard contents **only if** no other process changed
the clipboard since the write. If the clipboard changed in the meantime, the
newer contents are left untouched and the report notes it. Clipboard contents
are never logged or persisted.

On X11, TalkNib sends text to xsel over standard input. Applications and
clipboard managers can read the clipboard during paste. Only previous plain
text can be restored. Rich content and images can be lost. In Wayland copy
mode, pressing Copy deliberately leaves the transcript on the clipboard.

## Diagnostics

Diagnostic logs (when enabled) record technical events without user content.
There is no automatic upload. Crash reporting, if ever added, must be opt-in and
must never include transcripts or audio.

## Future features

Any future cloud or telemetry feature must be opt-in, clearly disclosed, and
must not weaken the defaults above. The core application must remain fully
functional offline after models are installed.
