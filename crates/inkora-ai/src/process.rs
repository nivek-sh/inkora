//! Running the agents' CLIs: finding them, feeding stdin, waiting with a
//! timeout and a cancel flag, and killing the whole process tree (npm shims
//! start node, which starts the real binary).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::{AiError, Result};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;

/// Finds a program: the configured path if it exists, otherwise on `PATH`
/// (preferring a real `.exe` over `.cmd` shims) and a few install folders.
pub(crate) fn find_program(name: &str, configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = configured {
        return p.is_file().then(|| p.to_path_buf());
    }
    let exts: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat"]
    } else {
        &[""]
    };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        dirs.push(PathBuf::from(&home).join(".local").join("bin"));
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        dirs.push(PathBuf::from(appdata).join("npm"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(&local).join("agy").join("bin"));
    }
    for ext in exts {
        for dir in &dirs {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// What an npm `.cmd` shim really runs.
#[derive(Debug, PartialEq)]
enum Shim {
    /// A script, with the node to run it.
    Node { node: PathBuf, script: PathBuf },
    /// A native program shipped in the package.
    Exe(PathBuf),
}

/// Reads an npm `.cmd` shim. Going around it avoids `cmd.exe`: it mangles
/// arguments with quotes or `%`, and cannot find `node` when `PATH` is
/// very long.
fn npm_shim(program: &Path) -> Option<Shim> {
    let ext = program.extension()?.to_string_lossy().to_lowercase();
    if ext != "cmd" {
        return None;
    }
    let text = std::fs::read_to_string(program).ok()?;
    let start = text.find("\"%dp0%\\node_modules\\")? + "\"%dp0%\\".len();
    let rest = &text[start..];
    let script = &rest[..rest.find('"')?];
    let dir = program.parent()?;
    let script = dir.join(script);
    if !script.is_file() {
        return None;
    }
    if script
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    {
        return Some(Shim::Exe(script));
    }
    let local = dir.join("node.exe");
    let node = if local.is_file() {
        local
    } else {
        find_program("node", None)?
    };
    Some(Shim::Node { node, script })
}

/// Hidden window, below-normal priority: the user keeps working meanwhile.
pub(crate) fn command(program: &Path) -> Command {
    let mut cmd = match npm_shim(program) {
        Some(Shim::Node { node, script }) => {
            let mut c = Command::new(node);
            c.arg(script);
            c
        }
        Some(Shim::Exe(exe)) => Command::new(exe),
        None => Command::new(program),
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    cmd
}

pub(crate) struct Output {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Runs to completion, writing `stdin` and collecting the output.
pub(crate) fn run(
    mut cmd: Command,
    stdin: Option<Vec<u8>>,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<Output> {
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| AiError::Provider(format!("no se pudo iniciar el programa: {e}")))?;
    if let Some(data) = stdin {
        let mut pipe = child.stdin.take().expect("piped");
        thread::spawn(move || {
            // A broken pipe means the program exited early; its output says why.
            let _ = pipe.write_all(&data);
        });
    }
    let out = read_to_end(child.stdout.take().expect("piped"));
    let err = read_to_end(child.stderr.take().expect("piped"));
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(io)? {
            break status;
        }
        if cancel.load(Ordering::Relaxed) {
            kill_tree(&mut child);
            return Err(AiError::Cancelled);
        }
        if started.elapsed() > timeout {
            kill_tree(&mut child);
            return Err(AiError::Timeout(timeout));
        }
        thread::sleep(Duration::from_millis(100));
    };
    Ok(Output {
        success: status.success(),
        stdout: out.join().unwrap_or_default(),
        stderr: err.join().unwrap_or_default(),
    })
}

fn read_to_end(mut r: impl Read + Send + 'static) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = r.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    })
}

/// Kills the child and everything it started.
pub(crate) fn kill_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let _ = cmd.status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Quick command for detection (`--version`, login status).
pub(crate) fn probe(program: &Path, args: &[&str]) -> Option<Output> {
    let mut cmd = command(program);
    cmd.args(args);
    run(cmd, None, Duration::from_secs(20), &AtomicBool::new(false)).ok()
}

fn io(e: std::io::Error) -> AiError {
    AiError::Provider(e.to_string())
}

/// Lowercased text, for matching error messages.
pub(crate) fn lower(s: &str) -> String {
    s.to_lowercase()
}

/// Whether an error message is about a used-up quota or rate limit.
pub(crate) fn looks_like_usage_limit(message: &str) -> bool {
    let m = lower(message);
    (m.contains("limit") && (m.contains("usage") || m.contains("reset") || m.contains("hit your")))
        || m.contains("rate limit")
        || m.contains("quota")
        || m.contains("resource_exhausted")
        || m.contains("too many requests")
        || m.contains("429")
}

/// Whether an error message is about a missing sign-in.
pub(crate) fn looks_like_signed_out(message: &str) -> bool {
    let m = lower(message);
    m.contains("not logged in")
        || m.contains("please run /login")
        || m.contains("invalid api key")
        || m.contains("auth_required")
        || m.contains("authentication required")
        || m.contains("unauthorized")
        || m.contains("401")
        || m.contains("sign in")
        || m.contains("log in")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_common_errors() {
        assert!(looks_like_usage_limit(
            "Claude AI usage limit reached|1796700000"
        ));
        assert!(looks_like_usage_limit(
            "You've hit your usage limit. Try again at 3:41 PM."
        ));
        assert!(looks_like_usage_limit("RESOURCE_EXHAUSTED: quota exceeded"));
        assert!(!looks_like_usage_limit("model not found"));
        assert!(looks_like_signed_out("Invalid API key · Please run /login"));
        assert!(!looks_like_signed_out("connection reset"));
    }
}

#[cfg(all(test, windows))]
mod shim_tests {
    use super::*;

    #[test]
    fn npm_shims_run_their_script_with_node() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("node_modules/@x/tool/bin/tool.js");
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        std::fs::write(&script, "").unwrap();
        std::fs::write(dir.path().join("node.exe"), "").unwrap();
        let shim = dir.path().join("tool.cmd");
        std::fs::write(
            &shim,
            r#"@ECHO off
endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\node_modules\@x\tool\bin\tool.js" %*
"#,
        )
        .unwrap();
        assert_eq!(
            npm_shim(&shim),
            Some(Shim::Node {
                node: dir.path().join("node.exe"),
                script: dir.path().join(r"node_modules\@x\tool\bin\tool.js"),
            })
        );
        assert!(npm_shim(&dir.path().join("node.exe")).is_none());

        // Shims that start a native program run it directly.
        let exe = dir.path().join("node_modules/@x/cli/bin/cli.exe");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "").unwrap();
        let shim = dir.path().join("cli.cmd");
        std::fs::write(&shim, r#""%dp0%\node_modules\@x\cli\bin\cli.exe"   %*"#).unwrap();
        assert_eq!(
            npm_shim(&shim),
            Some(Shim::Exe(
                dir.path().join(r"node_modules\@x\cli\bin\cli.exe")
            ))
        );
    }
}
