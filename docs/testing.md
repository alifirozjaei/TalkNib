# Testing

TalkNib's tests must run without a physical microphone, without network access
and without installed models for the default `cargo test --workspace` run. Real
model tests and platform tests are opt-in and documented below.

## Translation integration tests

Set TALKNIB_TEST_DATA_DIR to the data directory with the English/Persian
recognition model. Set TALKNIB_TRANSLATION_PACKS to an empty test cache or a
directory of verified TinyTranslate packs. Run:

    cargo test -p talknib-desktop translation::tests -- --include-ignored --nocapture

These opt-in tests fetch missing packs into the given cache and can run in
parallel. Once the packs are cached, they work offline. The speech tests play
the same WAV through ordinary dictation, translation, live typing and dictation
again on a single loaded engine. They cover English → German and Persian →
English, and check that the unmodified transcript returns after translation is
turned off. The fixture directory documents the synthetic samples.

## Running the tests

```sh
cargo test --workspace          # unit + integration tests, no network, no models
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo deny check                # licenses, advisories, sources, bans
```

### Real-model tests (tinyasr + synthetic speech)

`crates/talknib-asr-tiny/tests/real_model.rs` runs against an installed
`tinyasr-en-fa` model. Point `TALKNIB_TEST_DATA_DIR` at a TalkNib data directory
with that model installed:

```sh
export TALKNIB_DATA_DIR="$HOME/.local/share/talknib-test"
cargo run -p talknib-proto -- install tinyasr-en-fa      # ~29 MiB download
cargo build -p talknib-proto
TALKNIB_TEST_DATA_DIR="$TALKNIB_DATA_DIR" cargo test -p talknib-asr-tiny
```

Without the variable (or without the installed model) these tests print a skip
notice and pass.

What the real-model tests cover:

| Test | Checks |
|---|---|
| `engine_info_and_loaded_model` | engine info, loaded model, languages, unknown language rejected |
| `final_mode_transcribes_fixture_once` | final pass emits only `Commit` pieces + one `Finished`; transcript contains "hello world" / "voice typing test"; language `en`; nothing after terminal event |
| `live_mode_streams_partials_and_commits_once` | partial updates arrive, commits concatenate exactly to the final words (no duplicates), nothing after terminal event |
| `automatic_language_selection_picks_english` | empty language list → model picks `en` for the English fixture |
| `cancelled_session_ends_with_cancelled_and_emits_nothing_later` | cancel ends with `Cancelled`; no events afterwards; session is gone |
| `events_of_a_previous_session_never_reach_the_next_one` | cancelling a live session then running a new session: events are routed strictly by session id; both terminal events arrive; nothing after |
| `model_switch_is_refused_while_a_session_is_active` | different model while recording → `Busy`; same model reused; unload works after cancel |

## What the default test suite covers

| Crate | Tests |
|---|---|
| `talknib-core` | documented data-directory layout, layout creation, override precedence |
| `talknib-asr` | word joining (spaces, `join` flag, Persian/mixed text), terminal event classification |
| `talknib-asr-tiny` | language resolution (case/separator-insensitive, canonicalisation, duplicates, unknown codes), missing model files |
| `talknib-audio` | sinc resampling (48k→16k length/tone, 8k→16k, chunk independence, passthrough, invalid rates), mono channel averaging, integer sample scaling, chunk emission |
| `talknib-model-manager` | manifest validation rules (schema, checksums, URLs, file names, duplicates, unknown references, embedded catalog), SHA-256/gzip helpers, embedded manifest checks (38 models, 3 shared, HTTPS + pinned revision) |
| `talknib-model-manager` (integration, local HTTP server) | install with pause + Range resume + verify + active-model delete protection, shared resource downloaded once, interrupted transfer resumes, corrupt download rejected without touching working install, cancel removes partial, concurrent install rejected |
| `talknib-injection` | unsupported backend contract, default options, newline normalisation, platform injector construction; macOS UTF-16 batching never splits surrogate pairs; capabilities |
| `talknib-settings` | defaults, missing file, TOML save/load round-trip, partial files fill defaults, invalid values rejected, malformed file is an error |
| `talknib-session` | **Final:** final typing inserts exactly one transcript; cancel inserts nothing; microphone disconnection completes with warning; engine failure, injection failure (keeps transcript), empty transcript; events of other sessions ignored; no model / no target / self-target (`TalkNib itself`) rejected; busy/stop/cancel state rules; cancel during processing rejected; audio start failure. **Live:** only committed segments inserted exactly once and concatenating to the final transcript; partials only in previews; joined scripts without extra spaces; commits arriving during finish; fallback final insertion when no commit was emitted; cancel before/after commits; mid-session insertion failure stops the session with the spoken text; `Replace` warning without rewriting inserted text; microphone disconnection; pause/resume; preview spacing |

The `talknib-session` tests use a fake audio backend, a fake engine (emitting
real scripted `AsrEvent`s on the same channel design as the adapter) and a fake
injector that records every insertion. They run without a microphone, model or
display and cover the session-manager contract that the desktop app relies on.

### Desktop app manual checks (Milestone 1, performed on macOS)

1. Launch the app with `TALKNIB_DATA_DIR` pointing to a data directory with an
   installed model; confirm the log line `talknib: loaded model …` and the
   Dashboard cards (Active model, Engine loaded, Microphone, Shortcut &
   permissions).
2. Press the global shortcut (⌘⇧Space) with another application focused, wait,
   press it again: the log shows `session 1 -> starting/recording/processing/…`
   and the Dashboard shows the resulting state (`No speech detected` when the
   microphone input was silent).
3. Install a model from the Models page (progress, pause/cancel/resume, active
   switch), and confirm that the active model cannot be deleted.
4. Settings: change hotkey, language, microphone, injection method, clipboard
   restore, settle delay; saving persists `config.toml` and applies immediately.
5. Closing the window hides it; the tray menu keeps the app alive; *Quit TalkNib*
   exits.
6. Live typing (Milestone 2): set `recognition_mode = "live"` and
   `show_widget = true` in the data directory's `config.toml`. While a session
   records, the widget appears at the bottom center of the screen with state,
   elapsed time, preview text and Pause / Stop / Cancel. Reset
   `recognition_mode = "final"` afterwards if desired.

### Spoken E2E test used for validation (TTS through speakers)

Because the validation machine has no live speaker, speech was synthesized with
macOS `say` and played through the laptop speakers into the built-in
microphone:

```sh
# One test instance with its own data dir, model and a unique hotkey
TALKNIB_DATA_DIR=/tmp/talknib-e2e ./target/debug/talknib-desktop &

# Switch default output to the MacBook speakers and raise volume (restore after!)
# Activate TextEdit, clear document 1, then:
python3 press_combo.py 49 1 1 1 0        # Cmd+Alt+Shift+Space = start
say -v Samantha -r 150 "Hello world. This is a live voice typing test. ..."
python3 press_combo.py 49 1 1 1 0        # stop
osascript -e 'tell application "TextEdit" to get text of document 1'
```

Results: final mode → `Hello world, this is a voice typing test.`; live mode →
`Hello world! This is a live voice typing test. It should type committed words while I speak.`
with the widget visible mid-recording and auto-hidden afterwards. The audio
output device/volume were restored to their original settings after the test.

## Manual validation scripts used in Milestone 0

These were run on macOS 27.2.1 (Apple M3) with TextEdit as the external target.
They are documented here so they can be repeated.

### Text injection (clipboard) with Unicode and clipboard restoration

```sh
osascript -e 'tell application "TextEdit" to activate' \
          -e 'delay 0.4' \
          -e 'tell application "TextEdit" to set text of document 1 to ""'
printf 'ORIGINAL-CLIPBOARD-SENTINEL' | pbcopy
./target/release/talknib-proto inject --method clipboard --delay-secs 0 \
    --expect-app TextEdit --text "Hello TalkNib — سلام دنیا! 😀"
osascript -e 'tell application "TextEdit" to get text of document 1'
pbpaste   # must print ORIGINAL-CLIPBOARD-SENTINEL
```

### Native Unicode typing incl. newline, tab, emoji and Persian

```sh
./target/release/talknib-proto inject --method native --delay-secs 0 \
    --expect-app TextEdit --text $'abc\ndef\tghi 😀 سلام'
osascript -e 'tell application "TextEdit" to get text of document 1'
```

`--expect-app` refuses to inject unless the frontmost application matches, which
prevents typing into the wrong window.

### End-to-end (WAV → tinyasr → TextEdit)

```sh
( ./target/release/talknib-proto listen --model-id tinyasr-en-fa --lang en \
      --mode final --source wav:tests/fixtures/speech_en_hello.wav \
      --delay-secs 2 --inject clipboard & )
sleep 0.6
osascript -e 'tell application "TextEdit" to activate'
# wait for the prototype to finish, then:
osascript -e 'tell application "TextEdit" to get text of document 1'
```

Expected: `Hello world, this is a voice typing test.`

### Microphone capture statistics

```sh
./target/release/talknib-proto devices
./target/release/talknib-proto listen --model-id tinyasr-en-fa --lang en \
    --source mic --seconds 2 --delay-secs 0 --no-inject
```

## Fixtures

`tests/fixtures/*.wav` are synthetic speech generated with macOS `say` and
`ffmpeg` (see `tests/fixtures/generate.sh` and `README.md`). They contain no
personal data. Expected transcripts are checked loosely (key words) because TTS
output varies between macOS versions.

## Windows and macOS platform test matrices (planned)

The PRD application compatibility matrices are tracked in
`docs/platform-support.md`. Platform tests that need real GUI applications are
run manually before a release and their results recorded there. They are not
part of `cargo test`.

## CI

`.github/workflows/ci.yml` runs:

* `cargo fmt --all --check`
* `cargo clippy --workspace --all-targets -- -D warnings`
* `cargo test --workspace` on macOS and Windows
* `cargo check --workspace --target x86_64-pc-windows-msvc` on Linux (fast
  compile check of the Windows backend)
* `cargo deny check` (advisories, licenses, sources, bans)
