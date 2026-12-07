//! What Settings shows for each subscription agent: installed or not, its
//! version, whether it is signed in, and how to fix what is missing.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::ProviderKind;
use crate::process::{find_program, probe};

/// Versions this build was tested with, and the oldest that works.
pub fn tested_version(kind: ProviderKind) -> Option<(&'static str, &'static str)> {
    match kind {
        ProviderKind::ClaudeCode => Some(("2.1.337", "2.0.0")),
        ProviderKind::Codex => Some(("0.174.0", "0.150.0")),
        ProviderKind::OpenCode => Some(("2.4.5", "2.0.18")),
        ProviderKind::Antigravity => Some(("1.5.23", "1.5.1")),
        ProviderKind::OpenAiCompatible | ProviderKind::Anthropic => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CliStatus {
    pub kind: ProviderKind,
    pub program: Option<PathBuf>,
    pub version: Option<String>,
    /// `None` when the CLI has no way to tell without running a prompt.
    pub signed_in: Option<bool>,
    /// Plan or sign-in method, when the CLI reports it (never the e-mail).
    pub account: Option<String>,
    /// A problem to show (too old, not signed in…).
    pub warning: Option<String>,
}

impl CliStatus {
    pub fn ready(&self) -> bool {
        self.program.is_some() && self.signed_in != Some(false)
    }
}

/// Checks one subscription CLI. Runs a couple of quick commands; call off the
/// UI thread.
pub fn detect(kind: ProviderKind, configured: Option<&Path>) -> CliStatus {
    let mut status = CliStatus {
        kind,
        program: None,
        version: None,
        signed_in: None,
        account: None,
        warning: None,
    };
    let Some(name) = kind.program() else {
        return status;
    };
    let Some(program) = find_program(name, configured) else {
        return status;
    };
    status.version = probe(&program, &["--version"]).and_then(|o| parse_version(&o.stdout));
    match kind {
        ProviderKind::ClaudeCode => {
            if let Some(out) = probe(&program, &["auth", "status"]) {
                let v: Value = serde_json::from_str(out.stdout.trim()).unwrap_or(Value::Null);
                status.signed_in = v["loggedIn"].as_bool().or(Some(out.success));
                status.account = v["subscriptionType"]
                    .as_str()
                    .map(|plan| format!("Claude {}", capitalize(plan)))
                    .or_else(|| v["authMethod"].as_str().map(str::to_owned));
            }
        }
        ProviderKind::Codex => {
            if let Some(out) = probe(&program, &["login", "status"]) {
                let text = format!("{}{}", out.stdout, out.stderr);
                status.signed_in = Some(out.success && !text.to_lowercase().contains("not logged"));
                if text.contains("ChatGPT") {
                    status.account = Some("ChatGPT".into());
                } else if text.to_lowercase().contains("api key") {
                    status.account = Some("API key".into());
                }
            }
        }
        ProviderKind::OpenCode => {
            if let Some(out) = probe(&program, &["auth", "list"]) {
                let lines = out.stdout.lines().filter(|l| !l.trim().is_empty()).count();
                status.signed_in = Some(lines > 0);
            }
            if status
                .version
                .as_deref()
                .is_some_and(|v| v.starts_with('1'))
            {
                status.warning =
                    Some("Inkora necesita OpenCode 2 (npm install -g @opencode/cli)".into());
            }
        }
        // agy has no status command; "Probar conexión" tells.
        ProviderKind::Antigravity => {}
        ProviderKind::OpenAiCompatible | ProviderKind::Anthropic => {}
    }
    if status.warning.is_none()
        && let (Some(v), Some((_, min))) = (&status.version, tested_version(kind))
        && compare_versions(v, min).is_lt()
    {
        status.warning = Some(format!(
            "versión {v} demasiado antigua: se necesita {min} o posterior"
        ));
    }
    if status.warning.is_none() && status.signed_in == Some(false) {
        status.warning = Some(format!(
            "sin sesión iniciada: {}",
            kind.sign_in_command().unwrap_or_default()
        ));
    }
    status.program = Some(program);
    status
}

/// First `x.y.z` in the text.
fn parse_version(text: &str) -> Option<String> {
    text.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .find(|t| t.matches('.').count() >= 1 && t.split('.').all(|p| !p.is_empty()))
        .map(str::to_owned)
}

fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parse = |s: &str| -> Vec<u64> { s.split('.').filter_map(|p| p.parse().ok()).collect() };
    parse(a).cmp(&parse(b))
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// Opens a console window running the provider's sign-in command.
pub fn open_sign_in_terminal(kind: ProviderKind) -> std::io::Result<()> {
    let Some(command) = kind.sign_in_command() else {
        return Ok(());
    };
    #[cfg(windows)]
    {
        std::process::Command::new("cmd")
            .args([
                "/c",
                "start",
                "Inkora: iniciar sesión",
                "cmd",
                "/k",
                command,
            ])
            .spawn()
            .map(|_| ())
    }
    #[cfg(not(windows))]
    {
        let _ = command;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cli_versions() {
        assert_eq!(
            parse_version("2.1.337 (Claude Code)").as_deref(),
            Some("2.1.337")
        );
        assert_eq!(
            parse_version("codex-cli 0.174.0").as_deref(),
            Some("0.174.0")
        );
        assert_eq!(parse_version("opencode v2.4.5").as_deref(), Some("2.4.5"));
        assert_eq!(parse_version("1.5.23").as_deref(), Some("1.5.23"));
        assert!(compare_versions("1.5.23", "1.5.1").is_gt());
        assert!(compare_versions("0.99.0", "0.150.0").is_lt());
    }
}
