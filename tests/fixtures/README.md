# Test fixtures

Synthetic audio fixtures used by automated and manual tests. They contain
generated speech only — no recordings of real people.

| File | Content | Format |
|---|---|---|
| `speech_en_hello.wav` | "Hello world. This is a voice typing test." | 16 kHz mono, 16-bit PCM, 2.84 s |
| `speech_en_settings.wav` | "Please open the settings page and check the microphone. The meeting starts at three thirty." | 16 kHz mono, 16-bit PCM, 4.89 s |
| `speech_en_hello_44k_stereo.wav` | "Hello world." | 44.1 kHz stereo, 16-bit PCM, 0.96 s |
| `speech_fa_home.wav` | "سلام، من امروز در خانه هستم." | 16 kHz mono, 16-bit PCM, 2.76 s |

The Persian sample was generated with eSpeak NG (fa, 147 words/minute),
then resampled with ffmpeg. The English fixtures were produced on macOS with the built-in `say` synthesizer (voice
"Samantha") and converted with `ffmpeg`; see `generate.sh`. Regenerating them
on another machine may produce slightly different audio and therefore different
transcripts; the tests check for loose word matches, not an exact sentence.

These fixtures are test data, not part of the distributed application.
