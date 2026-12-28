//! Checksum and gzip helpers used by the installer.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use flate2::read::MultiGzDecoder;
use sha2::{Digest, Sha256};

/// Lowercase hex encoding of a digest.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0x0f) as usize] as char);
    }
    out
}

/// SHA-256 of a byte slice as lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex(&hasher.finalize())
}

/// Stream a file through SHA-256. Returns `(hex digest, byte count)`.
pub fn sha256_file(path: &Path) -> io::Result<(String, u64)> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((hex(&hasher.finalize()), total))
}

/// Result of unpacking an archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unpacked {
    /// SHA-256 of the unpacked bytes (lowercase hex).
    pub sha256: String,
    /// Number of unpacked bytes.
    pub size: u64,
}

/// Decompress a gzip archive to `dest` while hashing the output.
///
/// `dest` is truncated first. On failure `dest` may be partially written; callers
/// write to a staging path and remove it on error.
pub fn unpack_gzip_to_file(archive: &Path, dest: &Path) -> io::Result<Unpacked> {
    let source = File::open(archive)?;
    let mut decoder = MultiGzDecoder::new(io::BufReader::new(source));
    let mut out = File::create(dest)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let n = decoder.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        hasher.update(&buf[..n]);
        size += n as u64;
    }
    out.flush()?;
    out.sync_all()?;
    Ok(Unpacked {
        sha256: hex(&hasher.finalize()),
        size,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn hex_encodes_lowercase() {
        assert_eq!(hex(&[0x00, 0x0f, 0xa5, 0xff]), "000fa5ff");
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn unpack_roundtrips_and_hashes() {
        let dir = std::env::temp_dir().join(format!("talknib-archive-test-{}", std::process::id()));
        fs_create(&dir);
        let payload = b"TalkNib archive test payload ".repeat(1000);
        let archive = dir.join("a.gz");
        std::fs::write(&archive, gzip(&payload)).unwrap();
        let dest = dir.join("out.bin");
        let unpacked = unpack_gzip_to_file(&archive, &dest).unwrap();
        assert_eq!(unpacked.size, payload.len() as u64);
        assert_eq!(unpacked.sha256, sha256_hex(&payload));
        assert_eq!(std::fs::read(&dest).unwrap(), payload);
        let (file_sha, file_size) = sha256_file(&dest).unwrap();
        assert_eq!(file_sha, unpacked.sha256);
        assert_eq!(file_size, unpacked.size);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_archive_is_an_error() {
        let dir = std::env::temp_dir().join(format!("talknib-archive-bad-{}", std::process::id()));
        fs_create(&dir);
        let archive = dir.join("bad.gz");
        std::fs::write(&archive, b"this is not gzip").unwrap();
        let dest = dir.join("out.bin");
        assert!(unpack_gzip_to_file(&archive, &dest).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn fs_create(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
    }
}
