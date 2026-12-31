//! Pinned TinyTranslate packs shared by Models and Voice settings.
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::LazyLock;

use flate2::read::GzDecoder;

const REVISION: &str = "7a5531ca12c0712394664dd7dc9f94d888c9a6c5";
#[derive(serde::Deserialize)]
struct Pack {
    sha256: String,
    bytes: u64,
}

static PACKS: LazyLock<BTreeMap<String, Pack>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../resources/translation-packs.json"))
        .expect("invalid bundled translation manifest")
});

/// Packs stay compressed on disk. A pair reuses the core and language embeddings.
pub fn pack_sizes() -> BTreeMap<&'static str, u64> {
    PACKS
        .iter()
        .map(|(key, pack)| (key.as_str(), pack.bytes))
        .collect()
}

pub fn languages() -> Vec<String> {
    PACKS
        .keys()
        .filter(|key| key.as_str() != "core" && !key.contains('_'))
        .cloned()
        .collect()
}

/// Scan filenames once per snapshot. Inference verifies the actual bytes separately.
pub fn installed_directions(directory: &Path) -> BTreeMap<String, Vec<&'static str>> {
    let Ok(files) = fs::read_dir(directory) else {
        return BTreeMap::new();
    };
    let present: std::collections::BTreeSet<_> = files
        .flatten()
        .filter(|file| file.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|file| {
            let name = file.file_name();
            let key = name.to_str()?.strip_suffix(".ttpack.gz")?;
            PACKS.contains_key(key).then(|| key.to_owned())
        })
        .collect();
    if !present.contains("core") {
        return BTreeMap::new();
    }
    let mut installed = BTreeMap::new();
    for code in languages()
        .into_iter()
        .filter(|code| present.contains(code))
    {
        let mut roles = Vec::new();
        if present.contains(&format!("{code}_in")) {
            roles.push("source");
        }
        if present.contains(&format!("{code}_out")) {
            roles.push("target");
        }
        if !roles.is_empty() {
            installed.insert(code, roles);
        }
    }
    installed
}

#[derive(Debug)]
pub struct Pair {
    packs: [String; 5],
}

impl Pair {
    pub fn new(source: &str, target: &str) -> Result<Self, String> {
        let source = crate::catalog::base_language(source);
        let languages = languages();
        if !languages.contains(&source) || !languages.iter().any(|code| code == target) {
            return Err(
                "Unsupported translation language. Check the spoken and output languages.".into(),
            );
        }
        if source == target {
            return Err("Choose a different output language or turn translation off.".into());
        }
        Ok(Self {
            packs: [
                "core".into(),
                source.clone(),
                format!("{source}_in"),
                target.into(),
                format!("{target}_out"),
            ],
        })
    }

    /// Return the additional bytes for the shared engine, speech input and text output.
    /// Use the same checksum check as installation, even after an interrupted download.
    pub fn download_plan(&self, directory: &Path) -> [u64; 3] {
        let missing = |index: usize| {
            let name = &self.packs[index];
            if verified(directory, name) {
                0
            } else {
                PACKS[name].bytes
            }
        };
        [missing(0), missing(1) + missing(2), missing(3) + missing(4)]
    }

    pub fn install(
        &self,
        directory: &Path,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), String> {
        install_packs(directory, &self.packs, progress)
    }

    /// Check the checksum before passing any downloaded data to the engine.
    pub fn load(&self, directory: &Path) -> Result<[Vec<u8>; 5], String> {
        let mut buffers = std::array::from_fn(|_| Vec::new());
        for (name, buffer) in self.packs.iter().zip(&mut buffers) {
            let data = fs::read(directory.join(format!("{name}.ttpack.gz"))).map_err(|e| {
                format!("{name}: {e}. Verify and repair translation packs in Settings.")
            })?;
            if crate::sha256_hex(&data) != PACKS[name].sha256 {
                return Err(format!(
                    "Damaged {name} pack. Verify and repair translation packs in Settings."
                ));
            }
            GzDecoder::new(data.as_slice())
                .read_to_end(buffer)
                .map_err(|e| e.to_string())?;
        }
        Ok(buffers)
    }
}

#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Source,
    Target,
    Both,
}

impl Direction {
    fn keys(self, code: &str) -> Result<Vec<String>, String> {
        if !languages().iter().any(|known| known == code) {
            return Err("Unknown translation language.".into());
        }
        let suffixes: &[&str] = match self {
            Self::Source => &["in"],
            Self::Target => &["out"],
            Self::Both => &["in", "out"],
        };
        Ok(suffixes
            .iter()
            .map(|suffix| format!("{code}_{suffix}"))
            .collect())
    }

    pub fn install(
        self,
        directory: &Path,
        code: &str,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), String> {
        let mut packs = vec!["core".to_owned(), code.to_owned()];
        packs.extend(self.keys(code)?);
        install_packs(directory, &packs, progress)
    }

    /// The caller serializes model changes with settings updates.
    pub fn remove(self, directory: &Path, code: &str, active: Option<&Pair>) -> Result<(), String> {
        let keys = self.keys(code)?;
        if active.is_some_and(|pair| keys.iter().any(|key| pair.packs.contains(key))) {
            return Err("Switch the active language pair or turn translation off before removing this direction.".into());
        }
        let path = |name: &str| directory.join(format!("{name}.ttpack.gz"));
        let remove = |name: &str| match fs::remove_file(path(name)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("{name}: {error}")),
        };
        for key in keys {
            remove(&key)?;
        }
        // Both directions use the same language embedding. All languages share the core.
        if !path(&format!("{code}_in"))
            .try_exists()
            .map_err(|e| e.to_string())?
            && !path(&format!("{code}_out"))
                .try_exists()
                .map_err(|e| e.to_string())?
        {
            remove(code)?;
        }
        for key in PACKS.keys().filter(|name| name.contains('_')) {
            if path(key).try_exists().map_err(|e| e.to_string())? {
                return Ok(());
            }
        }
        remove("core")
    }
}

fn verified(directory: &Path, name: &str) -> bool {
    let path = directory.join(format!("{name}.ttpack.gz"));
    path.is_file()
        && crate::sha256_file(&path)
            .is_ok_and(|(hash, bytes)| bytes == PACKS[name].bytes && hash == PACKS[name].sha256)
}

fn install_packs(
    directory: &Path,
    packs: &[String],
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), String> {
    fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    // Freeze the missing set before emitting progress so shared files do not
    // change the denominator when we move to the next language.
    let missing: Vec<_> = packs
        .iter()
        .filter(|name| !verified(directory, name))
        .collect();
    let total: u64 = missing.iter().map(|name| PACKS[*name].bytes).sum();
    if total == 0 {
        return Ok(());
    }
    let mut downloaded = 0;
    progress(0, total);
    let agent = crate::http::agent();
    let mut chunk = vec![0_u8; 64 * 1024];
    for name in missing {
        let path = directory.join(format!("{name}.ttpack.gz"));
        let url = format!(
            "https://raw.githubusercontent.com/dkaraush/tinytranslate/{REVISION}/models/{name}.ttpack.gz"
        );
        let mut response = agent.get(url).call().map_err(|e| format!("{name}: {e}"))?;
        let expected = PACKS[name].bytes;
        let mut data = Vec::with_capacity(expected as usize);
        let mut reader = response.body_mut().as_reader().take(expected + 1);
        loop {
            let count = match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => count,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(format!("{name}: {e}")),
            };
            if data.len() + count > expected as usize {
                return Err(format!("Unexpected download size for {name}"));
            }
            data.extend_from_slice(&chunk[..count]);
            downloaded += count as u64;
            progress(downloaded, total);
        }
        if data.len() as u64 != PACKS[name].bytes || crate::sha256_hex(&data) != PACKS[name].sha256
        {
            return Err(format!("Checksum mismatch for {name}"));
        }
        let staging = path.with_extension(format!("{}.partial", std::process::id()));
        let write = || {
            let mut file = fs::File::create_new(&staging)?;
            file.write_all(&data)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&staging, &path)
        };
        if let Err(error) = write() {
            let _ = fs::remove_file(staging);
            return Err(error.to_string());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spoken_persian_to_written_english_only_needs_one_direction() {
        let pair = Pair::new("fa-IR", "en").unwrap();
        assert_eq!(pair.packs, ["core", "fa", "fa_in", "en", "en_out"]);
        let dir = std::env::temp_dir().join(format!("talknib-preview-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("fa_in.ttpack.gz"), b"damaged").unwrap();
        let sizes = pack_sizes();
        assert_eq!(
            pair.download_plan(&dir),
            [
                sizes["core"],
                sizes["fa"] + sizes["fa_in"],
                sizes["en"] + sizes["en_out"]
            ]
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn manifest_has_a_valid_size_for_every_pack() {
        let sizes = pack_sizes();
        assert_eq!(sizes.len(), languages().len() * 3 + 1);
        assert!(
            sizes
                .values()
                .all(|bytes| (1..=40 * 1024 * 1024).contains(bytes))
        );
        assert!(sizes["core"] > sizes["fa"]);
    }

    #[test]
    fn catalog_has_both_directions_for_every_language() {
        for code in languages() {
            for name in [format!("{code}_in"), format!("{code}_out")] {
                assert_eq!(PACKS[&name].sha256.len(), 64);
            }
        }
        assert_eq!(PACKS.len(), languages().len() * 3 + 1);
    }

    #[test]
    fn only_known_distinct_pairs_can_resolve_paths() {
        assert_eq!(
            Pair::new("ar-EG", "fr").unwrap().packs,
            ["core", "ar", "ar_in", "fr", "fr_out"]
        );
        for (source, target) in [
            ("en-US", "en"),
            ("unknown", "fr"),
            ("fa", "../en"),
            ("core", "fr"),
            ("fr", "de_out"),
        ] {
            assert!(Pair::new(source, target).is_err());
        }
    }

    #[test]
    fn translation_inventory_requires_core_embedding_and_direction() {
        let path = std::env::temp_dir().join(format!("talknib-inventory-{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        for name in [
            "de", "de_in", "de_out", "es", "es_out", "fr_in", "fa", "fa_in",
        ] {
            fs::write(path.join(format!("{name}.ttpack.gz")), b"fixture").unwrap();
        }
        assert!(installed_directions(&path).is_empty());
        fs::write(path.join("core.ttpack.gz"), b"fixture").unwrap();
        let packs = installed_directions(&path);
        assert_eq!(packs.len(), 3);
        assert_eq!(packs["de"], ["source", "target"]);
        assert_eq!(packs["es"], ["target"]);
        assert_eq!(packs["fa"], ["source"]);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn remove_preserves_active_direction_and_shared_files() {
        let path = std::env::temp_dir().join(format!("talknib-roles-{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        let file = |name: &str| path.join(format!("{name}.ttpack.gz"));
        for name in ["core", "de", "de_in", "de_out", "es", "es_out"] {
            fs::write(file(name), b"fixture").unwrap();
        }
        let active = Pair::new("de", "es").unwrap();
        assert!(Direction::Both.remove(&path, "de", Some(&active)).is_err());
        assert!(
            Direction::Target
                .remove(&path, "es", Some(&active))
                .is_err()
        );
        assert!(file("de_out").exists());
        Direction::Target
            .remove(&path, "de", Some(&active))
            .unwrap();
        assert!(file("de").exists());
        assert_eq!(installed_directions(&path)["de"], ["source"]);
        Direction::Source.remove(&path, "de", None).unwrap();
        assert!(!file("de").exists());
        assert!(file("core").exists());
        Direction::Both.remove(&path, "es", None).unwrap();
        assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
        fs::remove_dir(path).unwrap();
    }

    #[test]
    fn install_plans_are_directional_and_validate_codes_before_io() {
        assert_eq!(Direction::Source.keys("fa").unwrap(), ["fa_in"]);
        assert_eq!(Direction::Target.keys("fa").unwrap(), ["fa_out"]);
        assert_eq!(Direction::Both.keys("fa").unwrap(), ["fa_in", "fa_out"]);
        for code in ["../en", "core", "en_out", ""] {
            assert!(Direction::Both.keys(code).is_err());
        }
    }

    #[test]
    #[ignore = "downloads real packs into an isolated temporary directory"]
    fn real_direction_install_and_removal() {
        let directory =
            std::env::temp_dir().join(format!("talknib-packs-test-{}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let run = || -> Result<(), String> {
            let plan = Pair::new("fa", "en")?;
            let mut reports = Vec::new();
            Direction::Source.install(&directory, "fa", &mut |done, total| {
                reports.push((done, total))
            })?;
            let first_size = PACKS["core"].bytes + PACKS["fa"].bytes + PACKS["fa_in"].bytes;
            assert_eq!(reports.first(), Some(&(0, first_size)));
            assert_eq!(reports.last(), Some(&(first_size, first_size)));
            assert!(
                reports
                    .windows(2)
                    .all(|w| w[0].0 < w[1].0 && w[0].1 == w[1].1)
            );
            let [core, source, target] = plan.download_plan(&directory);
            assert_eq!((core, source), (0, 0));
            assert_eq!(target, PACKS["en"].bytes + PACKS["en_out"].bytes);

            reports.clear();
            plan.install(&directory, &mut |done, total| reports.push((done, total)))?;
            assert_eq!(reports.first(), Some(&(0, target)));
            assert_eq!(reports.last(), Some(&(target, target)));
            plan.install(&directory, &mut |_, _| panic!("already cached"))?;
            assert_eq!(plan.download_plan(&directory), [0; 3]);
            assert_eq!(fs::read_dir(&directory).unwrap().count(), 5);
            assert!(!directory.join("fa_out.ttpack.gz").exists());
            assert!(!directory.join("en_in.ttpack.gz").exists());
            assert_eq!(installed_directions(&directory)["fa"], ["source"]);
            assert_eq!(installed_directions(&directory)["en"], ["target"]);
            let pair = Pair::new("fa", "en")?;
            pair.load(&directory)?;
            Direction::Both.install(&directory, "en", &mut |_, _| {})?;
            assert_eq!(installed_directions(&directory)["en"], ["source", "target"]);
            Direction::Source.remove(&directory, "en", Some(&pair))?;
            pair.load(&directory)?;
            Direction::Target.remove(&directory, "en", None)?;
            Direction::Source.remove(&directory, "fa", None)?;
            assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);
            Ok(())
        };
        let outcome = run();
        fs::remove_dir_all(directory).unwrap();
        outcome.unwrap();
    }

    #[test]
    fn damaged_pack_fails_before_decompression() {
        let dir = std::env::temp_dir().join(format!("talknib-corrupt-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("core.ttpack.gz"), b"broken").unwrap();
        let error = Pair::new("de", "es").unwrap().load(&dir).unwrap_err();
        assert!(error.contains("Damaged"));
        fs::remove_dir_all(dir).unwrap();
    }
}
