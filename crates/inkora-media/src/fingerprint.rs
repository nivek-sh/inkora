//! Cheap identity for large media files that are referenced, not copied.
//!
//! Hashing a multi-gigabyte recording would make importing slow, so the
//! fingerprint covers the size plus the first and last MiB. That is enough to
//! tell "the same file, moved" from "a different file with the same name".

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use sha2::{Digest, Sha256};

const CHUNK: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFingerprint {
    pub size: u64,
    /// `sha256-head-tail:<hex>`
    pub hash: String,
}

pub fn fingerprint(path: &Path) -> std::io::Result<FileFingerprint> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut hasher = Sha256::new();
    hasher.update(size.to_le_bytes());

    let mut buf = vec![0u8; CHUNK as usize];
    let head = read_up_to(&mut file, &mut buf)?;
    hasher.update(&buf[..head]);

    if size > CHUNK {
        // The tail may overlap the head for files under 2 MiB; that is fine.
        file.seek(SeekFrom::Start(size - CHUNK))?;
        let tail = read_up_to(&mut file, &mut buf)?;
        hasher.update(&buf[..tail]);
    }

    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    Ok(FileFingerprint {
        size,
        hash: format!("sha256-head-tail:{hex}"),
    })
}

fn read_up_to(file: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..])? {
            0 => break,
            n => filled += n,
        }
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_content_same_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let data: Vec<u8> = (0..3 * CHUNK as usize).map(|i| (i % 251) as u8).collect();
        let a = dir.path().join("a.bin");
        let b = dir.path().join("b.bin");
        std::fs::write(&a, &data).unwrap();
        std::fs::write(&b, &data).unwrap();
        assert_eq!(fingerprint(&a).unwrap(), fingerprint(&b).unwrap());

        // A change in the tail is detected.
        let mut changed = data.clone();
        *changed.last_mut().unwrap() ^= 1;
        std::fs::write(&b, &changed).unwrap();
        assert_ne!(fingerprint(&a).unwrap(), fingerprint(&b).unwrap());
    }

    #[test]
    fn small_files_work() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("tiny");
        std::fs::write(&p, b"hola").unwrap();
        let fp = fingerprint(&p).unwrap();
        assert_eq!(fp.size, 4);
        assert!(fp.hash.starts_with("sha256-head-tail:"));
    }
}
