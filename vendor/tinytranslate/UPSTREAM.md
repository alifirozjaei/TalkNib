# TinyTranslate provenance

Rust sources, package manifest, README and license from
[upstream](https://github.com/dkaraush/tinytranslate/tree/7a5531ca12c0712394664dd7dc9f94d888c9a6c5).
TalkNib reformatted the Rust sources with rustfmt. Model weights are obtained
separately. To refresh resources/translation-packs.json, record the SHA-256
digest (sha256) and exact compressed length (bytes) for each file in the pinned
models directory using the filename without the .ttpack.gz suffix as key.
Update REVISION in the model manager together
with the engine and checksums, then run both translation integration tests
described in docs/testing.md.
