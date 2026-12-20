// desktop/launcher/src/settings.rs
// Persistent launcher settings (user-selectable storage location).
//
// The settings file lives at a FIXED per-user location
// (<userData>/launcher-settings.json) so it can point at a movable storage
// root without a chicken-and-egg problem: it must never live inside the
// storage tree it describes.
//
// Resolution precedence for storage and config directories:
//   1. Environment variable (PELDRUN_STORAGE_ROOT / PELDRUN_CONFIG_DIR)
//   2. The persisted value in this settings file
//   3. The default under <userData>/peldrun-home
//
// Safety rules:
// - A configured (settings-file) directory that is missing at boot is a hard
//   error: the drive may be disconnected. Silently creating a fresh empty
//   directory would hide the user's real data.
// - Candidates are validated (absolute, outside the install tree, creatable,
//   writable) before they are persisted. Cloud-synced and network locations
//   produce warnings, not errors.
// - Writes are atomic (tmp file + rename) so a crash cannot corrupt the file.
// - Unknown JSON keys are preserved for forward compatibility.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

pub const SETTINGS_FILE: &str = "launcher-settings.json";
const SCHEMA_VERSION: u32 = 1;

pub fn settings_path(user_data: &Path) -> PathBuf {
    user_data.join(SETTINGS_FILE)
}

/// Where a resolved directory came from, for diagnostics.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PathSource {
    Env,
    SettingsFile,
    Default,
}

impl PathSource {
    pub fn label(self) -> &'static str {
        match self {
            PathSource::Env => "environment override",
            PathSource::SettingsFile => "saved setting",
            PathSource::Default => "default",
        }
    }
}

#[derive(Clone, Default)]
pub struct Settings {
    pub storage_root: Option<PathBuf>,
    pub config_dir: Option<PathBuf>,
    /// Unknown keys from a newer launcher version; preserved on save.
    extra: Map<String, Value>,
}

impl Settings {
    /// A missing file is normal (first run) and yields defaults. A corrupt
    /// file is an error so the caller can warn and fall back explicitly.
    pub fn load(user_data: &Path) -> Result<Settings, String> {
        let path = settings_path(user_data);
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Settings::default());
            }
            Err(e) => return Err(format!("Cannot read {}: {}", path.display(), e)),
        };
        let value: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("{} is not valid JSON: {}", path.display(), e))?;
        let obj = value
            .as_object()
            .ok_or_else(|| format!("{} must contain a JSON object", path.display()))?;
        let mut extra = obj.clone();
        for key in ["version", "storage_root", "config_dir"] {
            extra.remove(key);
        }
        Ok(Settings {
            storage_root: read_path_field(obj, "storage_root", &path)?,
            config_dir: read_path_field(obj, "config_dir", &path)?,
            extra,
        })
    }

    pub fn save(&self, user_data: &Path) -> Result<(), String> {
        std::fs::create_dir_all(user_data)
            .map_err(|e| format!("Cannot create {}: {}", user_data.display(), e))?;
        let mut map = self.extra.clone();
        map.insert("version".to_string(), json!(SCHEMA_VERSION));
        match &self.storage_root {
            Some(p) => map.insert("storage_root".to_string(), json!(p.to_string_lossy())),
            None => map.remove("storage_root"),
        };
        match &self.config_dir {
            Some(p) => map.insert("config_dir".to_string(), json!(p.to_string_lossy())),
            None => map.remove("config_dir"),
        };
        let body = serde_json::to_string_pretty(&Value::Object(map))
            .map_err(|e| format!("Cannot serialize settings: {}", e))?;
        let tmp = user_data.join(format!("{}.tmp", SETTINGS_FILE));
        std::fs::write(&tmp, body)
            .map_err(|e| format!("Cannot write {}: {}", tmp.display(), e))?;
        std::fs::rename(&tmp, settings_path(user_data))
            .map_err(|e| format!("Cannot finalize settings file: {}", e))?;
        Ok(())
    }
}

fn read_path_field(
    obj: &Map<String, Value>,
    key: &str,
    file: &Path,
) -> Result<Option<PathBuf>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(PathBuf::from(s.trim()))),
        Some(Value::String(_)) => Ok(None),
        Some(_) => Err(format!(
            "{}: field '{}' must be a string path",
            file.display(),
            key
        )),
    }
}

fn choose(
    env_value: Option<String>,
    configured: Option<PathBuf>,
    default: PathBuf,
) -> (PathBuf, PathSource) {
    if let Some(value) = env_value {
        if !value.trim().is_empty() {
            return (PathBuf::from(value.trim()), PathSource::Env);
        }
    }
    if let Some(path) = configured {
        return (path, PathSource::SettingsFile);
    }
    (default, PathSource::Default)
}

/// A persisted directory must already exist at boot. Never auto-create it:
/// a missing directory usually means a disconnected drive, and a fresh empty
/// folder would silently detach the user from their real data.
pub fn ensure_dir_present(path: &Path, what: &str) -> Result<(), String> {
    if path.is_dir() {
        return Ok(());
    }
    Err(format!(
        "The configured {} directory {} is missing. If it lives on an external or network drive, reconnect the drive and start again. Refusing to create a fresh empty directory to avoid hiding existing data. Edit {} to change the location.",
        what,
        path.display(),
        SETTINGS_FILE
    ))
}

pub fn resolve_storage_root(
    user_data: &Path,
    settings: &Settings,
) -> Result<(PathBuf, PathSource), String> {
    let (path, source) = choose(
        std::env::var("PELDRUN_STORAGE_ROOT").ok(),
        settings.storage_root.clone(),
        user_data.join("peldrun-home").join("storage"),
    );
    if source == PathSource::SettingsFile {
        ensure_dir_present(&path, "storage")?;
    }
    Ok((path, source))
}

pub fn resolve_config_dir(
    user_data: &Path,
    settings: &Settings,
) -> Result<(PathBuf, PathSource), String> {
    let (path, source) = choose(
        std::env::var("PELDRUN_CONFIG_DIR").ok(),
        settings.config_dir.clone(),
        user_data.join("peldrun-home").join("config"),
    );
    if source == PathSource::SettingsFile {
        ensure_dir_present(&path, "config")?;
    }
    Ok((path, source))
}

/// Validate a user-chosen storage location before persisting it. On success
/// the directory exists, a write probe has succeeded and been removed, and
/// the returned list carries non-fatal warnings (cloud sync, network volume,
/// low free space, filesystem root).
pub fn validate_storage_candidate(
    candidate: &Path,
    install_root: Option<&Path>,
) -> Result<Vec<String>, String> {
    if candidate.as_os_str().is_empty() {
        return Err("The storage location must not be empty.".to_string());
    }
    if !candidate.is_absolute() {
        return Err(format!(
            "The storage location must be an absolute path: {}",
            candidate.display()
        ));
    }
    let normalized = canonicalize_lenient(candidate);
    if let Some(install) = install_root {
        let install_normalized = canonicalize_lenient(install);
        if is_inside(&normalized, &install_normalized) {
            return Err(format!(
                "The storage location must not be inside the application install directory ({}). Choose a folder outside it so upgrades and uninstalls never touch your data.",
                install.display()
            ));
        }
    }
    std::fs::create_dir_all(candidate).map_err(|e| {
        format!(
            "Cannot create storage directory {}: {}",
            candidate.display(),
            e
        )
    })?;
    let probe = candidate.join(format!(".peldrun-write-test-{}", std::process::id()));
    std::fs::write(&probe, b"peldrun write probe").map_err(|e| {
        format!(
            "Storage directory {} is not writable: {}",
            candidate.display(),
            e
        )
    })?;
    let _ = std::fs::remove_file(&probe);

    let mut warnings = Vec::new();
    let lowered = normalized.to_string_lossy().to_lowercase();

    const CLOUD_MARKERS: [&str; 6] = [
        "onedrive",
        "dropbox",
        "google drive",
        "my drive",
        "mobile documents",
        "icloud",
    ];
    if CLOUD_MARKERS.iter().any(|m| lowered.contains(m)) {
        warnings.push(
            "This folder appears to be cloud-synced. Sync engines can corrupt or duplicate live databases; prefer a local folder.".to_string(),
        );
    }
    #[cfg(windows)]
    if lowered.starts_with("\\\\") {
        warnings.push(
            "This is a network (UNC) path. Databases on network shares can be slow or unreliable; prefer a local disk.".to_string(),
        );
    }
    #[cfg(target_os = "macos")]
    if lowered.starts_with("/volumes/") {
        warnings.push(
            "This folder is on a mounted volume (external or network). It may be unavailable at startup; prefer the internal disk.".to_string(),
        );
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    if lowered.starts_with("/mnt/") || lowered.starts_with("/media/") {
        warnings.push(
            "This folder is on a mounted volume (external or removable). It may be unavailable at startup; prefer a persistent location.".to_string(),
        );
    }
    if normalized
        .components()
        .filter(|c| matches!(c, std::path::Component::Normal(_)))
        .count()
        == 0
    {
        warnings.push(
            "Using a drive or filesystem root is not recommended; choose a dedicated folder such as <drive>/PELDRUN-Data.".to_string(),
        );
    }
    if let Ok(free) = fs2::available_space(candidate) {
        const MIN_RECOMMENDED: u64 = 2 * 1024 * 1024 * 1024;
        if free < MIN_RECOMMENDED {
            warnings.push(format!(
                "Low free space at this location ({:.1} GiB). At least 2 GiB is recommended for databases and project files.",
                free as f64 / (1024.0 * 1024.0 * 1024.0)
            ));
        }
    }
    Ok(warnings)
}

/// Canonicalize the longest existing ancestor, then re-append the missing
/// tail. This lets containment checks work for paths that do not exist yet
/// and follows symlinks on the existing portion.
pub(crate) fn canonicalize_lenient(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(real) = std::fs::canonicalize(&existing) {
            let mut out = strip_verbatim(real);
            for part in tail.iter().rev() {
                out.push(part);
            }
            return out;
        }
        let Some(parent) = existing.parent().map(Path::to_path_buf) else {
            return path.to_path_buf();
        };
        if let Some(name) = existing.file_name() {
            tail.push(name.to_os_string());
        }
        existing = parent;
    }
}

/// Remove Windows verbatim prefixes (\\?\ and \\?\UNC\) so comparisons and
/// warnings see ordinary path forms.
fn strip_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy().into_owned();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            PathBuf::from(format!(r"\\{}", rest))
        } else if let Some(rest) = s.strip_prefix(r"\\?\") {
            PathBuf::from(rest)
        } else {
            PathBuf::from(s)
        }
    }
    #[cfg(not(windows))]
    {
        path
    }
}

pub(crate) fn is_inside(child: &Path, parent: &Path) -> bool {
    #[cfg(windows)]
    {
        let c = child.to_string_lossy().to_lowercase();
        let p = parent.to_string_lossy().to_lowercase();
        Path::new(&c).starts_with(Path::new(&p))
    }
    #[cfg(not(windows))]
    {
        child.starts_with(parent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn scratch(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "peldrun-settings-{}-{}-{}",
            tag,
            std::process::id(),
            n
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_file_loads_defaults() {
        let dir = scratch("missing");
        let s = Settings::load(&dir).unwrap();
        assert!(s.storage_root.is_none());
        assert!(s.config_dir.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_load_roundtrip_preserves_unknown_keys() {
        let dir = scratch("roundtrip");
        let store = dir.join("store");
        let mut s = Settings {
            storage_root: Some(store.clone()),
            ..Default::default()
        };
        s.extra.insert("future_flag".to_string(), json!(true));
        s.save(&dir).unwrap();
        let loaded = Settings::load(&dir).unwrap();
        assert_eq!(loaded.storage_root, Some(store));
        assert_eq!(loaded.extra.get("future_flag"), Some(&json!(true)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_file_is_an_error() {
        let dir = scratch("corrupt");
        std::fs::write(settings_path(&dir), "{not json").unwrap();
        assert!(Settings::load(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn precedence_env_then_settings_then_default() {
        let default = PathBuf::from("/tmp/default-storage");
        let configured = PathBuf::from("/tmp/configured-storage");
        let (p, src) = choose(
            Some(" /tmp/env-storage ".to_string()),
            Some(configured.clone()),
            default.clone(),
        );
        assert_eq!((p, src), (PathBuf::from("/tmp/env-storage"), PathSource::Env));
        let (p, src) = choose(
            Some("   ".to_string()),
            Some(configured.clone()),
            default.clone(),
        );
        assert_eq!((p, src), (configured, PathSource::SettingsFile));
        let (p, src) = choose(None, None, default.clone());
        assert_eq!((p, src), (default, PathSource::Default));
    }

    #[test]
    fn missing_configured_dir_is_a_hard_error() {
        let dir = scratch("gone");
        let missing = dir.join("not-created");
        assert!(ensure_dir_present(&missing, "storage").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_rejects_relative_and_install_internal_paths() {
        assert!(validate_storage_candidate(Path::new("relative/path"), None).is_err());
        let install = scratch("install");
        let inside = install.join("resources").join("data");
        assert!(validate_storage_candidate(&inside, Some(&install)).is_err());
        let _ = std::fs::remove_dir_all(&install);
    }

    #[test]
    fn validate_accepts_writable_dir_and_cleans_probe() {
        let base = scratch("valid");
        let candidate = base.join("store");
        let warnings = validate_storage_candidate(&candidate, None).unwrap();
        assert!(candidate.is_dir());
        assert!(warnings.len() <= 2);
        let entries: Vec<_> = std::fs::read_dir(&candidate).unwrap().collect();
        assert!(entries.is_empty(), "write probe must be removed");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn validate_warns_on_cloud_synced_paths() {
        let base = scratch("cloud");
        let candidate = base.join("OneDrive").join("PELDRUN-Data");
        let warnings = validate_storage_candidate(&candidate, None).unwrap();
        assert!(warnings.iter().any(|w| w.contains("cloud-synced")));
        let _ = std::fs::remove_dir_all(&base);
    }
}
