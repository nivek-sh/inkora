//! Finds the native tools Inkora runs: `ffprobe` and `libmpv-2.dll`.
//!
//! Search order:
//! 1. An environment variable (`INKORA_FFPROBE`, `INKORA_LIBMPV`).
//! 2. Next to the executable (installed builds).
//! 3. `vendor/` in the working directory and in the workspace (development).
//! 4. For ffprobe only, the `PATH`.

use std::path::{Path, PathBuf};

/// Workspace root at build time, for development runs from any directory.
const WORKSPACE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

fn candidates(env: &str, file: &str, vendor_subdir: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(p) = std::env::var_os(env) {
        out.push(PathBuf::from(p));
    }
    if let Ok(exe) = std::env::current_exe() {
        out.push(exe.with_file_name(file));
    }
    out.push(Path::new("vendor").join(vendor_subdir).join(file));
    out.push(
        Path::new(WORKSPACE)
            .join("vendor")
            .join(vendor_subdir)
            .join(file),
    );
    out
}

pub fn libmpv() -> Option<PathBuf> {
    candidates("INKORA_LIBMPV", "libmpv-2.dll", "mpv")
        .into_iter()
        .find(|p| p.is_file())
}

pub fn ffprobe() -> Option<PathBuf> {
    ffmpeg_tool("INKORA_FFPROBE", "ffprobe")
}

pub fn ffmpeg() -> Option<PathBuf> {
    ffmpeg_tool("INKORA_FFMPEG", "ffmpeg")
}

fn ffmpeg_tool(env: &str, name: &str) -> Option<PathBuf> {
    let exe = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    candidates(env, &exe, "ffmpeg")
        .into_iter()
        .find(|p| p.is_file())
        .or_else(|| find_in_path(&exe))
}

fn find_in_path(file: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(file))
        .find(|p| p.is_file())
}
