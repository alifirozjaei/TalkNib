# Model Management

Model management is a first-class feature of TalkNib. It is implemented in
`talknib-model-manager` and is independent of any ASR adapter: the manager only
knows the versioned manifest and the files it installs.

## Manifest

The catalog lives in `resources/model-manifest/manifest.json` and is embedded
into the binary at compile time (`include_str!`). It is never hardcoded in UI
components.

* `schema_version`: `1` (the only version this build accepts).
* `manifest_version`: `2026.12.27` (date the catalog was generated).
* `engine`: `tinyasr` crate version `0.1.0`, API version `9`.
* `sources`: pinned upstream revision
  `7a22af6ecb5b28aab96afb92be6b528b079a4d7d` of
  `TelegramMessenger/TinyASR` on HuggingFace. Every `download_url` contains this
  revision, so catalog entries stay reproducible even if upstream changes.
* `shared`: shared engine resources, installed once and reused by all models:

  | Id | Kind | Required | Installed file |
  |---|---|---|---|
  | `silero-vad` | VAD | yes | `models/shared/silero_vad.onnx` |
  | `tinypar` | paragraphing | no | `models/shared/tinypar.tpar` |
  | `tinylid` | language identification | no | `models/shared/tinylid.bin` |

* `models`: 38 TinyASR language packs. Each entry contains:

  | Field | Meaning |
  |---|---|
  | `id` | `tinyasr-<pack>`, e.g. `tinyasr-en-fa` |
  | `display_name` | Human readable language summary |
  | `languages` | Base language codes covered (e.g. `en`, `fa`) |
  | `language_variants` | Exact recognizer codes (e.g. `uz-Latn`, `uz-Cyrl`, `ja-Hira`) |
  | `version` | Model release date (`2026.12.17`) |
  | `filename` / `installed_filename` | Archive name and name of the installed file (`model.tzf`) |
  | `download_url` | HTTPS URL pinned to the manifest revision |
  | `download_size` | Archive size in bytes |
  | `installed_size` | Unpacked size in bytes (from the gzip ISIZE trailer) |
  | `sha256` | SHA-256 of the archive (HuggingFace LFS object id) |
  | `license` | `GPL-3.0-or-later` |
  | `attribution` | Upstream attribution text |
  | `engine_version` | `tinyasr 0.1.0 (api 9)` |
  | `requires` / `optional` | Shared resource ids |

Regenerate the manifest with `python3 scripts/generate-model-manifest.py` after
changing the pinned revision. The generator validates nothing by itself; the
crate validates the manifest on load (`Manifest::validate`):

* schema version is supported, non-empty ids/names/versions;
* every SHA-256 is 64 lowercase hex characters;
* every URL is `https://` (plain `http://` is accepted only for `127.0.0.1` /
  `localhost` so tests can run a local server);
* installed file names are plain names (no separators, no `..`);
* sizes are positive; ids are unique; `requires` / `optional` reference existing
  shared resources; downloaded archive names are unique per installed file.

## Directory layout

```
<data>/models/
├── asr/
│   └── tinyasr-en-fa/
│       ├── model.tzf                 installed recognizer (uncompressed)
│       └── .talknib-installed.json   install marker
├── shared/
│   ├── silero_vad.onnx
│   ├── .talknib-installed-silero-vad.json
│   ├── tinypar.tpar
│   └── .talknib-installed-tinypar.json
└── downloads/
    ├── en-fa.tzf.gz.part             resumable partial download
    └── silero_vad.onnx.gz.part
```

Install marker (`.talknib-installed.json`):

```json
{
  "id": "tinyasr-en-fa",
  "manifest_version": "2026.12.27",
  "archive_sha256": "026ec5da…",
  "installed_sha256": "35464d05…",
  "installed_size": 34619127,
  "installed_at": 1798000000
}
```

## States

| State | Meaning |
|---|---|
| `NotInstalled` | No marker, no partial download |
| `Downloading { downloaded, total }` | Transfer in progress (`InstallProgress`) |
| `Paused { downloaded, total }` | `.part` file exists; `install` resumes it |
| `Verifying` | Archive downloaded; SHA-256 checked |
| `Installing` | Unpacking into staging and swapping in |
| `Installed` | Marker matches the manifest and the file size matches |
| `Loading` / `Loaded` | Runtime states reported by the engine/session layer |
| `Failed { message }` | Terminal failure (reported by callers; not persisted) |
| `UpdateAvailable { installed_version }` | Installed model differs from the manifest entry |

`ModelManager::state(id)` derives persistent states from disk. Transient states
travel through `InstallProgress`; `InstallProgress::state()` maps them to
`ModelState`.

## Install flow

`ModelManager::install_model(id, &mut |progress| action)` runs on a background
thread (never on the UI thread):

1. Reject a second concurrent operation for the same model
   (`AlreadyInProgress`).
2. Install each required shared resource first. Already-current shared
   resources are skipped, so installing ten models downloads `silero-vad` once.
3. If the model is already `Installed`, emit `Installed` and return.
4. Download or resume the archive to `downloads/<archive>.part`:
   * an existing `.part` shorter than the archive is hashed and the request
     continues with `Range: bytes=N-`;
   * a server that answers `200` instead of `206` restarts from zero;
   * the SHA-256 is computed incrementally over the prefix and the new bytes;
   * the progress callback may return `Pause` (flush, keep `.part`, return
     `InstallOutcome::Paused`) or `Cancel` (delete `.part`, return
     `ModelError::Cancelled`);
   * more bytes than announced → `SizeMismatch`; connection ends early →
     `Incomplete` / `Http` error with the partial file kept for resume.
5. Verify the archive SHA-256 against the manifest (`Verifying`). On mismatch
   the `.part` is removed (`ChecksumMismatch`).
6. Unpack with a streaming gzip decoder into a staging file while hashing and
   counting the output. The unpacked size must equal `installed_size`
   (`SizeMismatch`).
7. Write the install marker into the staging directory (tinyasr) or next to the
   shared file.
8. Swap into place with renames: the previous model directory (or shared file)
   is renamed to `.old-<id>-<pid>`, the staging path is renamed to the final
   path, and only then is the old path removed. If the swap fails the old path
   is restored.
9. Delete the `.part`, emit `Installed`.

Because steps 4–9 never modify an installed model until a verified replacement
is ready, **a failed download or corrupt archive can never corrupt an existing
installation**.

## Operations

| Operation | Behaviour |
|---|---|
| `install_model(id, progress)` | Install/resume the model and its required shared resources |
| `install_shared(id, progress)` | Install/resume one shared resource (e.g. `tinypar`) |
| `state(id)` | Persistent state from disk |
| `verify_model(id)` / `verify_shared(id)` | Re-hash the installed file; compare with marker, manifest size and archive hash |
| `delete_model(id)` | Refuse if active (`ModelInUse`) or in progress; remove marker first, then directory and `.part` |
| `delete_shared(id)` | Remove shared file, marker and `.part` |
| `set_active_model(Some(id))` | Mark the default/active model (must be installed); protects it from deletion |
| `storage_usage()` | Bytes used by `asr/`, `shared/` and `downloads/` |
| `partial_download_size(id)` | Size of a resumable `.part` file |

## Security properties

* HTTPS only (loopback HTTP for tests); URLs pinned to an upstream revision.
* SHA-256 of the archive is verified before any byte is unpacked.
* Unpacked size is verified; markers record both archive and installed hashes.
* Unpacked file names come from the validated manifest (plain names only), so
  a manifest cannot write outside the model directory.
* No downloaded content is ever executed.
* `verify_model` detects later tampering of the installed file.

## Adding a model or updating the catalog

1. Update the pinned revision / metadata in `scripts/generate-model-manifest.py`.
2. Run it; review the diff of `resources/model-manifest/manifest.json`.
3. Run `cargo test -p talknib-model-manager` (manifest validation, local HTTP
   install tests) and `cargo deny check licenses`.
4. Keep the `license` and `attribution` fields accurate: they are shown in the
   app and ship with the model metadata.
