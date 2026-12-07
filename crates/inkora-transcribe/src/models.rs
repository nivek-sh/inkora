//! Whisper and VAD models: catalog, lookup and verified downloads.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: &'static str,
    pub file: &'static str,
    pub url: &'static str,
    pub size: u64,
    /// SHA-256 published by Hugging Face (LFS object id).
    pub sha256: &'static str,
    pub label: &'static str,
}

pub const LARGE_V3_TURBO_Q5: ModelInfo = ModelInfo {
    id: "large-v3-turbo-q5_0",
    file: "ggml-large-v3-turbo-q5_0.bin",
    url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
    size: 574_041_195,
    sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
    label: "Large v3 Turbo (q5)",
};

pub const SMALL: ModelInfo = ModelInfo {
    id: "small",
    file: "ggml-small.bin",
    url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.bin",
    size: 487_601_967,
    sha256: "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b",
    label: "Small",
};

pub const BASE: ModelInfo = ModelInfo {
    id: "base",
    file: "ggml-base.bin",
    url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin",
    size: 147_951_465,
    sha256: "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe",
    label: "Base",
};

/// Silero voice activity detection: skips silence and music before decoding.
pub const VAD: ModelInfo = ModelInfo {
    id: "silero-v6.2.0",
    file: "ggml-silero-v6.2.0.bin",
    url: "https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin",
    size: 885_098,
    sha256: "2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987",
    label: "Silero VAD",
};

pub const CATALOG: &[ModelInfo] = &[LARGE_V3_TURBO_Q5, SMALL, BASE];

/// The default model for this build: turbo on GPU (ADR 0003); on CPU turbo
/// would take several times the audio length, so `small`.
pub fn default_model() -> ModelInfo {
    if crate::backend() == "cpu" {
        SMALL
    } else {
        LARGE_V3_TURBO_Q5
    }
}

pub fn by_id(id: &str) -> Option<ModelInfo> {
    CATALOG.iter().copied().find(|m| m.id == id)
}

/// Where models are looked up and downloaded to.
#[derive(Debug, Clone)]
pub struct Models {
    /// Downloads go here (`<data>/models`).
    dir: PathBuf,
    /// Also searched, read-only (the repo's `models/` during development).
    extra: Vec<PathBuf>,
}

impl Models {
    pub fn new(dir: PathBuf) -> Self {
        Self::with_extra(dir, default_extra_dirs())
    }

    pub fn with_extra(dir: PathBuf, extra: Vec<PathBuf>) -> Self {
        Self { dir, extra }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Path of an installed model whose size matches the catalog.
    pub fn find(&self, model: &ModelInfo) -> Option<PathBuf> {
        std::iter::once(&self.dir)
            .chain(&self.extra)
            .map(|d| d.join(model.file))
            .find(|p| std::fs::metadata(p).is_ok_and(|m| m.len() == model.size))
    }

    /// Returns the model, downloading it first if needed. `progress` gets
    /// downloaded/total bytes. Resumes a previous partial download.
    pub fn ensure(
        &self,
        model: &ModelInfo,
        cancel: &AtomicBool,
        progress: impl FnMut(u64, u64),
    ) -> Result<PathBuf> {
        if let Some(path) = self.find(model) {
            return Ok(path);
        }
        std::fs::create_dir_all(&self.dir)?;
        let dest = self.dir.join(model.file);
        download(model, &dest, cancel, progress)?;
        Ok(dest)
    }
}

fn download(
    model: &ModelInfo,
    dest: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64, u64),
) -> Result<()> {
    let part = dest.with_extension("bin.part");
    let mut hasher = Sha256::new();
    let mut have = match File::open(&part) {
        Ok(mut f) => hash_into(&mut f, &mut hasher)?,
        Err(_) => 0,
    };
    if have > model.size {
        std::fs::remove_file(&part)?;
        hasher = Sha256::new();
        have = 0;
    }

    if have < model.size {
        tracing::info!(model = model.id, from = have, "downloading");
        let response = http_agent()
            .get(model.url)
            .header("Range", &format!("bytes={have}-"))
            .call()
            .with_context(|| format!("descargando {}", model.file))?;
        if have > 0 && response.status().as_u16() != 206 {
            // The server ignored the range: start over.
            hasher = Sha256::new();
            have = 0;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .append(have > 0)
            .truncate(have == 0)
            .open(&part)?;
        let mut reader = response.into_body().into_reader();
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            if cancel.load(Ordering::Relaxed) {
                bail!("cancelado");
            }
            let n = reader.read(&mut buf).context("leyendo la descarga")?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])?;
            hasher.update(&buf[..n]);
            have += n as u64;
            progress(have, model.size);
        }
        file.flush()?;
    }

    if have != model.size {
        bail!(
            "descarga incompleta de {}: {have} de {} bytes",
            model.file,
            model.size
        );
    }
    let digest = hex(&hasher.finalize());
    if digest != model.sha256 {
        let _ = std::fs::remove_file(&part);
        bail!(
            "el archivo descargado de {} no coincide con su SHA-256",
            model.file
        );
    }
    std::fs::rename(&part, dest)?;
    Ok(())
}

/// Read-only places with models: `INKORA_MODELS_DIR` and, during
/// development, the repository's `models/` folder.
fn default_extra_dirs() -> Vec<PathBuf> {
    let mut extra = Vec::new();
    if let Some(p) = std::env::var_os("INKORA_MODELS_DIR") {
        extra.push(PathBuf::from(p));
    }
    extra.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models"));
    extra
}

/// HTTP client using the operating system's TLS and certificate store.
fn http_agent() -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    ureq::Agent::config_builder()
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into()
}

fn hash_into(file: &mut File, hasher: &mut Sha256) -> Result<u64> {
    let mut buf = vec![0u8; 1024 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(total);
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_urls_point_at_their_files() {
        for m in CATALOG.iter().chain([&VAD]) {
            assert!(m.url.ends_with(m.file), "{}", m.id);
            assert_eq!(m.sha256.len(), 64);
        }
        assert_eq!(by_id("small"), Some(SMALL));
    }

    #[test]
    fn find_requires_the_exact_size() {
        let dir = tempfile::tempdir().unwrap();
        let models = Models {
            dir: dir.path().to_path_buf(),
            extra: Vec::new(),
        };
        std::fs::write(dir.path().join(VAD.file), b"truncated").unwrap();
        assert_eq!(models.find(&VAD), None);
    }
}
