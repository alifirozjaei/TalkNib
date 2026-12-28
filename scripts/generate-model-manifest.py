#!/usr/bin/env python3
"""Generate resources/model-manifest/manifest.json from the pinned TinyASR model release.

Development helper only. The generated manifest is committed and embedded into
talknib-model-manager at compile time; the application never runs this script.

Source of truth:
  - HuggingFace repo: TelegramMessenger/TinyASR
  - Pinned revision:  HF_REVISION below (files are immutable LFS objects)
  - Checksums/sizes: HuggingFace LFS metadata (sha256 oid + byte size)
  - Installed sizes: gzip ISIZE trailer of each artifact (range request, last 4 bytes)
  - Language variants: checkpoints/float32/<pack>/config.json -> text_config."lang.N"
"""

import concurrent.futures
import json
import pathlib
import re
import struct
import urllib.request

HF_REPO = "TelegramMessenger/TinyASR"
HF_REVISION = "7a22af6ecb5b28aab96afb92be6b528b079a4d7d"
MODEL_VERSION = "2026.12.17"
MANIFEST_VERSION = "2026.12.27"
SCHEMA_VERSION = 1
ENGINE = {"name": "tinyasr", "crate_version": "0.1.0", "api_version": 9}
LICENSE = "GPL-3.0-or-later"
ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "resources" / "model-manifest" / "manifest.json"

LANG_NAMES = {
    "af": "Afrikaans", "am": "Amharic", "ar": "Arabic", "as": "Assamese", "az": "Azerbaijani",
    "ba": "Bashkir", "be": "Belarusian", "bg": "Bulgarian", "bn": "Bengali", "bs": "Bosnian",
    "cs": "Czech", "da": "Danish", "de": "German", "el": "Greek", "en": "English", "es": "Spanish",
    "et": "Estonian", "fa": "Persian", "fi": "Finnish", "fr": "French", "gu": "Gujarati",
    "he": "Hebrew", "hi": "Hindi", "hr": "Croatian", "hu": "Hungarian", "hy": "Armenian",
    "id": "Indonesian", "is": "Icelandic", "it": "Italian", "ja": "Japanese", "ka": "Georgian",
    "kk": "Kazakh", "km": "Khmer", "kn": "Kannada", "ko": "Korean", "ku": "Kurdish", "ky": "Kyrgyz",
    "lo": "Lao", "lt": "Lithuanian", "lv": "Latvian", "mk": "Macedonian", "ml": "Malayalam",
    "mn": "Mongolian", "mr": "Marathi", "ms": "Malay", "my": "Burmese", "nl": "Dutch",
    "no": "Norwegian", "or": "Odia", "pa": "Punjabi", "pl": "Polish", "pt": "Portuguese",
    "ro": "Romanian", "ru": "Russian", "si": "Sinhala", "sk": "Slovak", "sl": "Slovenian",
    "sq": "Albanian", "sr": "Serbian", "sv": "Swedish", "ta": "Tamil", "te": "Telugu",
    "tg": "Tajik", "th": "Thai", "tk": "Turkmen", "tr": "Turkish", "tt": "Tatar", "uk": "Ukrainian",
    "ur": "Urdu", "uz": "Uzbek", "vi": "Vietnamese", "yue": "Cantonese", "zh": "Chinese",
}

SHARED = {
    "silero-vad": {
        "display_name": "Silero VAD",
        "kind": "vad",
        "required": True,
        "installed_filename": "silero_vad.onnx",
        "attribution": "Silero VAD (snakers4/silero-vad, MIT), packaged inside the TinyASR release.",
    },
    "tinypar": {
        "display_name": "tinypar paragraph formatter",
        "kind": "paragraphing",
        "required": False,
        "installed_filename": "tinypar.tpar",
        "attribution": "tinypar, part of TinyASR by dkaraush (GPL-3.0-or-later).",
    },
    "tinylid": {
        "display_name": "tinylid spoken language identifier",
        "kind": "language-id",
        "required": False,
        "installed_filename": "tinylid.bin",
        "attribution": "tinylid, part of TinyASR by dkaraush (GPL-3.0-or-later).",
    },
}


def fetch(url, headers=None):
    req = urllib.request.Request(url, headers=headers or {"User-Agent": "talknib-manifest-generator"})
    with urllib.request.urlopen(req, timeout=60) as resp:
        return resp.read()


def base_languages(variants):
    out = []
    for v in variants:
        base = re.split(r"[-_]", v)[0]
        if base not in out:
            out.append(base)
    return out


def display_name(variants):
    langs = base_languages(variants)
    names = [LANG_NAMES.get(l, l) for l in langs]
    if len(names) <= 3:
        return " + ".join(names)
    return f"{names[0]}, {names[1]}, {names[2]} + {len(names) - 3} more"


def main():
    tree = json.loads(fetch(f"https://huggingface.co/api/models/{HF_REPO}/tree/main/models?expand=true"))
    entries = [e for e in tree if e["type"] == "file"]

    def last_four(entry):
        name = entry["path"].split("/")[-1]
        url = f"https://huggingface.co/{HF_REPO}/resolve/{HF_REVISION}/models/{name}"
        return name, struct.unpack("<I", fetch(url, {"Range": "bytes=-4"})[-4:])[0]

    with concurrent.futures.ThreadPoolExecutor(8) as ex:
        installed_sizes = dict(ex.map(last_four, entries))

    def language_variants(pack):
        cfg = json.loads(fetch(f"https://huggingface.co/{HF_REPO}/resolve/{HF_REVISION}/checkpoints/float32/{pack}/config.json"))
        tc = cfg.get("text_config", {})
        pairs = [(int(k.split(".")[1]), v) for k, v in tc.items() if re.fullmatch(r"lang\.\d+", k)]
        return [v for _, v in sorted(pairs)]

    packs = sorted(e["path"].split("/")[-1][: -len(".tzf.gz")] for e in entries if e["path"].endswith(".tzf.gz"))
    with concurrent.futures.ThreadPoolExecutor(8) as ex:
        variants = dict(zip(packs, ex.map(language_variants, packs)))

    shared, models = [], []
    for e in sorted(entries, key=lambda e: e["path"]):
        name = e["path"].split("/")[-1]
        sha = e["lfs"]["oid"]
        size = e["size"]
        url = f"https://huggingface.co/{HF_REPO}/resolve/{HF_REVISION}/models/{name}"
        installed = installed_sizes[name]

        if name in ("silero_vad.onnx.gz", "tinypar.tpar.gz", "tinylid.bin.gz"):
            sid = {"silero_vad.onnx.gz": "silero-vad", "tinypar.tpar.gz": "tinypar", "tinylid.bin.gz": "tinylid"}[name]
            meta = SHARED[sid]
            shared.append({
                "id": sid,
                "display_name": meta["display_name"],
                "kind": meta["kind"],
                "required": meta["required"],
                "version": MODEL_VERSION,
                "filename": name,
                "installed_filename": meta["installed_filename"],
                "download_url": url,
                "download_size": size,
                "installed_size": installed,
                "sha256": sha,
                "license": LICENSE,
                "attribution": meta["attribution"],
                "engine_version": f"tinyasr {ENGINE['crate_version']} (api {ENGINE['api_version']})",
            })
            continue

        assert name.endswith(".tzf.gz"), name
        pack = name[: -len(".tzf.gz")]
        v = variants[pack]
        models.append({
            "id": f"tinyasr-{pack}",
            "engine": "tinyasr",
            "display_name": display_name(v),
            "languages": base_languages(v),
            "language_variants": v,
            "version": MODEL_VERSION,
            "filename": name,
            "installed_filename": "model.tzf",
            "download_url": url,
            "download_size": size,
            "installed_size": installed,
            "sha256": sha,
            "license": LICENSE,
            "attribution": "TinyASR model pack "
            f"'{pack}' by dkaraush (GPL-3.0-or-later). Trained primarily on YODAS v3 (ESPnet, CC BY 3.0).",
            "engine_version": f"tinyasr {ENGINE['crate_version']} (api {ENGINE['api_version']})",
            "requires": ["silero-vad"],
            "optional": ["tinypar"],
        })

    manifest = {
        "schema_version": SCHEMA_VERSION,
        "manifest_version": MANIFEST_VERSION,
        "generated_at": "2026-12-27T00:00:00Z",
        "engine": ENGINE,
        "license": LICENSE,
        "sources": [{
            "name": "TinyASR models on HuggingFace",
            "url": f"https://huggingface.co/{HF_REPO}",
            "revision": HF_REVISION,
        }],
        "attribution": "TinyASR by dkaraush (https://github.com/dkaraush/tinyasr), GPL-3.0-or-later. "
        "Models trained primarily on YODAS v3 (ESPnet, CC BY 3.0). Voice activity detection uses Silero VAD (MIT).",
        "shared": shared,
        "models": models,
    }
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote {OUT}: {len(models)} models, {len(shared)} shared resources, {OUT.stat().st_size} bytes")


if __name__ == "__main__":
    main()
