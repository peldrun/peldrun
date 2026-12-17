// desktop/launcher/src/paths.rs
// Resource discovery for both run modes (Phase 2 closure, decisions D1/D2/D5).
//
// Development mode: the launcher runs from a repository checkout.
//   backend source   <repo>/backend
//   prepared assets  <repo>/desktop/build/{env,frontend,backend}
//   scratch space    <repo>/desktop/launcher/.dev-data  (security-test paths)
//
// Packaged mode: the launcher runs from an install directory. No repository,
// no development tools and no writable install directory are assumed.
//   <install>/peldrun-launcher(.exe)
//   <install>/resources/backend/omweb/main.py
//   <install>/resources/frontend/server.js
//   <install>/resources/env/{python,node,browsers}
//   <install>/resources/env.json
// Scratch state and logs live under the per-OS user data directory.
//
// PELDRUN_RESOURCES_DIR overrides discovery so the packaged layout can be
// exercised without an installer (Phase 2 gate). It must point at resources/.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AppMode {
    Development,
    Packaged,
}

impl AppMode {
    pub fn label(self) -> &'static str {
        match self {
            AppMode::Development => "development",
            AppMode::Packaged => "packaged",
        }
    }
}

#[derive(Clone)]
pub struct Layout {
    pub mode: AppMode,
    /// Repository root (development) or install root (packaged).
    pub root: PathBuf,
    /// desktop/build (development) or <install>/resources (packaged).
    pub resources: PathBuf,
    pub backend_dir: PathBuf,
    pub frontend_standalone_dir: PathBuf,
    /// Present only in development mode (next dev fallback).
    pub frontend_dev_dir: Option<PathBuf>,
    pub env_dir: PathBuf,
    pub manifest_path: PathBuf,
    pub browsers_dir: PathBuf,
    /// Port files and other per-run scratch state.
    pub state_dir: PathBuf,
    pub log_dir: PathBuf,
}

impl Layout {
    pub fn discover(user_data: &Path) -> Result<Self, String> {
        // 1) Explicit override wins, mirroring PELDRUN_STORAGE_ROOT semantics.
        if let Ok(value) = std::env::var("PELDRUN_RESOURCES_DIR") {
            if !value.trim().is_empty() {
                let resources = PathBuf::from(value.trim());
                if !has_backend_marker(&resources.join("backend")) {
                    return Err(format!(
                        "PELDRUN_RESOURCES_DIR={} has no backend/omweb/main.py",
                        resources.display()
                    ));
                }
                let root = resources
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| resources.clone());
                return Ok(Self::packaged(root, resources, user_data));
            }
        }

        // 2) Packaged layout near the executable (authoritative for installs).
        for start in exe_then_cwd() {
            for dir in start.ancestors() {
                let resources = dir.join("resources");
                if has_backend_marker(&resources.join("backend")) {
                    return Ok(Self::packaged(dir.to_path_buf(), resources, user_data));
                }
            }
        }

        // 3) Development checkout (preserves the previous find_repo_root logic).
        for start in cwd_then_exe() {
            for dir in start.ancestors() {
                if has_backend_marker(&dir.join("backend")) && dir.join("desktop").is_dir() {
                    return Ok(Self::development(dir.to_path_buf()));
                }
            }
        }

        Err(
            "Could not locate application resources: expected a packaged resources/ directory \
             next to the executable, or a repository checkout containing backend/omweb/main.py."
                .to_string(),
        )
    }

    pub fn frontend_dev_bin(&self) -> Option<PathBuf> {
        self.frontend_dev_dir.as_ref().map(|dir| {
            dir.join("node_modules")
                .join("next")
                .join("dist")
                .join("bin")
                .join("next")
        })
    }

    fn development(root: PathBuf) -> Self {
        let resources = root.join("desktop").join("build");
        let env_dir = resources.join("env");
        let env_browsers = env_dir.join("browsers");
        let browsers_dir = if env_browsers.is_dir() {
            env_browsers
        } else {
            root.join(".playwright-browsers")
        };
        let state_dir = root.join("desktop").join("launcher").join(".dev-data");
        let log_dir = state_dir.join("logs");
        Self {
            mode: AppMode::Development,
            backend_dir: root.join("backend"),
            frontend_standalone_dir: resources.join("frontend"),
            frontend_dev_dir: Some(root.join("frontend")),
            manifest_path: resources.join("env.json"),
            resources,
            env_dir,
            browsers_dir,
            state_dir,
            log_dir,
            root,
        }
    }

    fn packaged(root: PathBuf, resources: PathBuf, user_data: &Path) -> Self {
        let env_dir = resources.join("env");
        Self {
            mode: AppMode::Packaged,
            backend_dir: resources.join("backend"),
            frontend_standalone_dir: resources.join("frontend"),
            frontend_dev_dir: None,
            manifest_path: resources.join("env.json"),
            browsers_dir: env_dir.join("browsers"),
            state_dir: user_data.join("run"),
            log_dir: user_data.join("logs"),
            env_dir,
            resources,
            root,
        }
    }
}

fn has_backend_marker(backend_dir: &Path) -> bool {
    backend_dir.join("omweb").join("main.py").is_file()
}

fn exe_then_cwd() -> Vec<PathBuf> {
    let mut starts = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            starts.push(parent.to_path_buf());
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        starts.push(cwd);
    }
    starts
}

fn cwd_then_exe() -> Vec<PathBuf> {
    let mut starts = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        starts.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            starts.push(parent.to_path_buf());
        }
    }
    starts
}
