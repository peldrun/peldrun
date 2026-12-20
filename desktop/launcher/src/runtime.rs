// desktop/launcher/src/runtime.rs
// Runtime resolution from the environment manifest (decision D2).
//
// env.json is produced by desktop/scripts/prepare-env.mjs and ships inside the
// resources directory. Interpreter paths come from the manifest so the core
// hardcodes no platform-specific layout; platform defaults are a fallback for
// manifests written before the Node component existed.
//
// Policy:
//   - Packaged mode never falls back to system interpreters: a release must
//     not depend on whatever the user happens to have in PATH (D2).
//   - Development mode may fall back to system Node, loudly, to keep the dev
//     loop fast. Python is always embedded.
//   - A Node version or platform that disagrees with the manifest is a hard
//     error: the environment is stale or foreign; re-run prepare-env.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::paths::{AppMode, Layout};

pub struct Manifest {
    pub id: String,
    pub platform: Option<String>,
    pub python_rel: Option<String>,
    pub node_rel: Option<String>,
    pub node_version: Option<String>,
    pub verified: bool,
}

pub struct Runtimes {
    pub python: PathBuf,
    pub node: PathBuf,
    pub node_version: String,
}

pub fn resolve(layout: &Layout) -> Result<Runtimes, String> {
    let manifest = load_manifest(&layout.manifest_path)?;
    if layout.mode == AppMode::Packaged && manifest.is_none() {
        return Err(format!(
            "{} is missing; the installation is incomplete.",
            layout.manifest_path.display()
        ));
    }
    if let Some(m) = &manifest {
        if let Some(platform) = &m.platform {
            if platform != platform_key() {
                return Err(format!(
                    "Environment was built for {} but this machine is {}. Rebuild with prepare-env.mjs on the target platform.",
                    platform,
                    platform_key()
                ));
            }
        }
        if m.verified {
            println!("[OK]   Environment {} (hash-verified)", m.id);
        } else {
            println!("[WARN] Environment {} is NOT hash-verified; development only.", m.id);
        }
    }

    let python_rel = manifest
        .as_ref()
        .and_then(|m| m.python_rel.clone())
        .unwrap_or_else(|| default_python_rel().to_string());
    let python = layout.env_dir.join(python_rel);
    if !python.is_file() {
        return Err(format!(
            "Embedded Python not found at {}. Run: node desktop/scripts/prepare-env.mjs",
            python.display()
        ));
    }

    let node_rel = manifest
        .as_ref()
        .and_then(|m| m.node_rel.clone())
        .unwrap_or_else(|| default_node_rel().to_string());
    let embedded = layout.env_dir.join(node_rel);
    let (node, node_version) = if embedded.is_file() {
        let version = node_version(&embedded)?;
        if let Some(pinned) = manifest.as_ref().and_then(|m| m.node_version.as_deref()) {
            if !versions_match(&version, pinned) {
                return Err(format!(
                    "Embedded Node reports {} but the manifest pins {}. Re-run: node desktop/scripts/prepare-env.mjs",
                    version, pinned
                ));
            }
        }
        (embedded, version)
    } else {
        match layout.mode {
            AppMode::Packaged => {
                return Err(format!(
                    "Embedded Node not found at {}. A packaged build must ship the pinned runtime (D2); PATH is never used.",
                    embedded.display()
                ));
            }
            AppMode::Development => {
                let system = PathBuf::from("node");
                let version = node_version(&system).map_err(|_| {
                    "Node runtime not found. Run: node desktop/scripts/prepare-env.mjs".to_string()
                })?;
                println!(
                    "[WARN] Embedded Node is missing; using system Node {} from PATH. Development only: a packaged build must ship the pinned runtime (D2).",
                    version
                );
                (system, version)
            }
        }
    };

    Ok(Runtimes { python, node, node_version })
}

fn load_manifest(path: &Path) -> Result<Option<Manifest>, String> {
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("Cannot read {}: {}", path.display(), e))?;
    parse_manifest(&text)
        .map(Some)
        .map_err(|e| format!("Invalid manifest {}: {}", path.display(), e))
}

fn parse_manifest(text: &str) -> Result<Manifest, String> {
    let value: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let field = |key: &str| value.get(key).and_then(|v| v.as_str()).map(str::to_string);
    Ok(Manifest {
        id: field("id").unwrap_or_default(),
        platform: field("platform"),
        python_rel: field("python"),
        node_rel: field("node"),
        node_version: field("nodeVersion"),
        verified: value.get("verified").and_then(|v| v.as_bool()).unwrap_or(false),
    })
}

fn node_version(node: &Path) -> Result<String, String> {
    let output = Command::new(node)
        .arg("--version")
        .output()
        .map_err(|e| format!("Cannot run Node at {}: {}", node.display(), e))?;
    if !output.status.success() {
        return Err(format!("Node at {} did not report its version.", node.display()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// "v22.24.0" and "22.24.0" describe the same runtime.
fn versions_match(actual: &str, pinned: &str) -> bool {
    actual.trim().trim_start_matches('v') == pinned.trim().trim_start_matches('v')
}

fn default_python_rel() -> &'static str {
    if cfg!(windows) {
        "python/python.exe"
    } else {
        "python/bin/python3"
    }
}

fn default_node_rel() -> &'static str {
    if cfg!(windows) {
        "node/node.exe"
    } else {
        "node/bin/node"
    }
}

/// Must match the KEY computed by prepare-env.mjs.
pub(crate) fn platform_key() -> &'static str {
    if cfg!(windows) {
        if cfg!(target_arch = "aarch64") { "win32-arm64" } else { "win32-x64" }
    } else if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") { "darwin-arm64" } else { "darwin-x64" }
    } else if cfg!(target_arch = "aarch64") {
        "linux-arm64"
    } else {
        "linux-x64"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_match_ignores_v_prefix() {
        assert!(versions_match("v22.24.0", "22.24.0"));
        assert!(versions_match(" v22.24.0\n", "22.24.0"));
        assert!(!versions_match("v22.23.0", "22.24.0"));
    }

    #[test]
    fn parses_manifest_with_node_component() {
        let m = parse_manifest(
            r#"{"id":"abc123","platform":"win32-x64","python":"python/python.exe","node":"node/node.exe","nodeVersion":"22.24.0","verified":true}"#,
        )
        .unwrap();
        assert_eq!(m.id, "abc123");
        assert_eq!(m.node_rel.as_deref(), Some("node/node.exe"));
        assert_eq!(m.node_version.as_deref(), Some("22.24.0"));
        assert!(m.verified);
    }

    #[test]
    fn parses_legacy_manifest_without_node() {
        let m = parse_manifest(r#"{"id":"old","python":"python/bin/python3"}"#).unwrap();
        assert!(m.node_rel.is_none());
        assert!(m.node_version.is_none());
        assert!(!m.verified);
    }
}
