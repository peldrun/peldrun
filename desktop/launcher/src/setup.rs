// desktop/launcher/src/setup.rs
// First-run setup wizard, served by the launcher itself on the public origin.
//
// Why a local web page and not a native dialog: one codebase works on
// Windows, macOS and Linux, and it avoids the native-UI main-thread issues
// on Unix. The wizard rides the SAME security gate as the app (Host /
// Origin / session cookie / one-time bootstrap ticket) - there is no new
// security surface.
//
// Flow:
//   1. run() detects a genuine first run (see needs_setup) and calls
//      run_setup() with the already-bound public listener.
//   2. The browser opens via the one-time bootstrap ticket; the setup loop
//      exchanges it for the session cookie and redirects to the wizard.
//   3. The user picks a storage folder (validated + persisted) or keeps the
//      default, then the loop returns and normal startup proceeds.
//   4. The page keeps polling /__peldrun_setup/state; once the real proxy
//      takes over the listener it answers with live boot stages, and the
//      page redirects to the app when phase == running.
//
// CI safety: the wizard is skipped when PELDRUN_NO_BROWSER=1, when
// PELDRUN_SKIP_SETUP=1, or when PELDRUN_TEST_SECRETS_FILE is set, so the
// smoke and security harnesses (fresh temp profiles) never block on it.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::security::{Decision, Session};
use crate::{paths, runtime, settings, status};

const MAX_HEAD_BYTES: usize = 64 * 1024;
const MAX_HEAD_LINES: usize = 100;
const MAX_BODY_BYTES: u64 = 8 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(15);

pub const SETUP_PATH: &str = "/__peldrun_setup";
const PAGE_HTML: &str = include_str!("setup_page.html");
// Locale data lives in a separate asset so translations (Arabic and any
// future language) stay out of the page logic. Injected at serve time.
const PAGE_LOCALES: &str = include_str!("setup_locales.json");

/// The setup/progress page with its locale data injected. The placeholder
/// token in setup_page.html is a valid JS string literal, replaced here by
/// the JSON object from setup_locales.json.
fn setup_html() -> String {
    PAGE_HTML.replace("\"__PELDRUN_LOCALES__\"", PAGE_LOCALES)
}

/// Shared context for launcher-local endpoints, used by both the setup loop
/// and the running proxy.
pub struct LocalContext {
    pub reporter: Arc<status::Reporter>,
    pub user_data: PathBuf,
    /// Static setup/progress info (components, default storage) shared by the
    /// wizard loop and the running proxy's state endpoint.
    pub info: serde_json::Value,
}

pub enum SetupOutcome {
    Completed,
    Exit,
}

pub fn needs_setup(user_data: &Path, current: &settings::Settings) -> bool {
    needs_setup_inner(
        std::env::var("PELDRUN_SKIP_SETUP").as_deref() == Ok("1"),
        std::env::var("PELDRUN_NO_BROWSER").as_deref() == Ok("1"),
        std::env::var("PELDRUN_TEST_SECRETS_FILE").is_ok(),
        std::env::var("PELDRUN_STORAGE_ROOT").ok(),
        current.storage_root.as_deref(),
        user_data.join("peldrun-home").join("storage").is_dir(),
    )
}

fn needs_setup_inner(
    skip: bool,
    no_browser: bool,
    test_mode: bool,
    env_root: Option<String>,
    configured: Option<&Path>,
    default_exists: bool,
) -> bool {
    if skip || no_browser || test_mode {
        return false;
    }
    if env_root.is_some_and(|v| !v.trim().is_empty()) {
        return false;
    }
    if configured.is_some() {
        return false;
    }
    !default_exists
}

pub fn run_setup(
    listener: &TcpListener,
    session: Arc<Session>,
    local: Arc<LocalContext>,
    layout: &paths::Layout,
) -> Result<SetupOutcome, String> {
    let install_root = if layout.mode == paths::AppMode::Packaged {
        Some(layout.root.clone())
    } else {
        None
    };

    match crate::open_browser(&session.bootstrap_url()) {
        Ok(()) => crate::ok("Setup wizard opened in your browser."),
        Err(message) => crate::warn(&message),
    }
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    crate::ok(&format!(
        "If it did not open, visit http://127.0.0.1:{}{}",
        port, SETUP_PATH
    ));

    // Blocking accept is fine here: the loop only ends through a wizard
    // action (Completed / Exit), never through an external shutdown flag.
    loop {
        let (stream, _peer) = listener
            .accept()
            .map_err(|e| format!("Setup server accept failed: {}", e))?;
        match handle_connection(stream, &session, &local, &local.info, install_root.as_deref()) {
            Ok(Action::None) => {}
            Ok(Action::Completed) => return Ok(SetupOutcome::Completed),
            Ok(Action::Exit) => return Ok(SetupOutcome::Exit),
            Err(e) => crate::warn(&format!("Setup connection error: {}", e)),
        }
    }
}

/// Launcher-local endpoints served by the RUNNING proxy (after setup).
pub fn handle_local<W: Write>(
    writer: &mut W,
    method: &str,
    path: &str,
    local: &LocalContext,
) -> io::Result<()> {
    if method != "GET" {
        return respond(writer, 405, "text/plain; charset=utf-8", b"Method Not Allowed");
    }
    if path == "/__peldrun_setup/state" {
        let snap = local.reporter.snapshot();
        let mut state = local.info.clone();
        if let Some(obj) = state.as_object_mut() {
            obj.insert("phase".to_string(), serde_json::json!(snap.phase.key()));
            obj.insert("percent".to_string(), serde_json::json!(snap.percent()));
            obj.insert("stage".to_string(), serde_json::json!(snap.stage.map(|s| s.label())));
            obj.insert("stage_index".to_string(), serde_json::json!(snap.stage.map(|s| s.index() + 1)));
            obj.insert("stages_total".to_string(), serde_json::json!(status::STAGE_COUNT));
        }
        return respond(writer, 200, "application/json", state.to_string().as_bytes());
    }
    if path == SETUP_PATH {
        // Past setup, the wizard URL just sends the user to the app.
        return redirect(writer, "/");
    }
    respond(writer, 404, "text/plain; charset=utf-8", b"Not Found")
}

enum Action {
    None,
    Completed,
    Exit,
}

struct LocalRequest {
    method: String,
    target: String,
    path: String,
    headers: Vec<(String, String)>,
    body_len: u64,
}

fn handle_connection(
    stream: TcpStream,
    session: &Arc<Session>,
    local: &Arc<LocalContext>,
    state: &serde_json::Value,
    install_root: Option<&Path>,
) -> io::Result<Action> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);

    let req = match read_request(&mut reader)? {
        Some(req) => req,
        None => return Ok(Action::None),
    };

    match session.check(&req.method, &req.target, &req.headers) {
        Decision::Reject(code, reason) => {
            let body = format!("{} {}\n", code, reason);
            respond(&mut writer, code, "text/plain; charset=utf-8", body.as_bytes())?;
            return Ok(Action::None);
        }
        Decision::Bootstrap => {
            let head = format!(
                "HTTP/1.1 302 Found\r\nLocation: {}\r\nSet-Cookie: {}\r\nCache-Control: no-store\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                SETUP_PATH,
                session.set_cookie()
            );
            writer.write_all(head.as_bytes())?;
            writer.flush()?;
            return Ok(Action::None);
        }
        Decision::Allow => {}
    }

    if req.body_len > MAX_BODY_BYTES {
        respond(&mut writer, 413, "text/plain; charset=utf-8", b"Payload Too Large")?;
        return Ok(Action::None);
    }

    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") => redirect(&mut writer, SETUP_PATH)?,
        ("GET", SETUP_PATH) => {
            respond(&mut writer, 200, "text/html; charset=utf-8", setup_html().as_bytes())?;
        }
        ("GET", "/__peldrun_setup/state") => {
            respond(&mut writer, 200, "application/json", state.to_string().as_bytes())?;
        }
        ("POST", "/__peldrun_setup/storage") => {
            let body = read_body(&mut reader, req.body_len)?;
            let payload = match handle_storage_post(local, install_root, &body) {
                Ok(warnings) => serde_json::json!({"ok": true, "warnings": warnings}),
                Err(message) => serde_json::json!({"ok": false, "error": message}),
            };
            respond(&mut writer, 200, "application/json", payload.to_string().as_bytes())?;
        }
        ("POST", "/__peldrun_setup/complete") => {
            let _ = read_body(&mut reader, req.body_len)?;
            respond(&mut writer, 200, "application/json", b"{\"ok\":true}")?;
            return Ok(Action::Completed);
        }
        ("POST", "/__peldrun_setup/exit") => {
            let _ = read_body(&mut reader, req.body_len)?;
            respond(&mut writer, 200, "application/json", b"{\"ok\":true}")?;
            return Ok(Action::Exit);
        }
        _ => respond(&mut writer, 404, "text/plain; charset=utf-8", b"Not Found")?,
    }
    Ok(Action::None)
}

fn handle_storage_post(
    local: &LocalContext,
    install_root: Option<&Path>,
    body: &[u8],
) -> Result<Vec<String>, String> {
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|e| format!("Invalid request body: {}", e))?;
    let raw = value
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Missing 'path' field.".to_string())?;
    apply_storage_choice(&local.user_data, raw, install_root)
}

fn apply_storage_choice(
    user_data: &Path,
    raw_path: &str,
    install_root: Option<&Path>,
) -> Result<Vec<String>, String> {
    let candidate = PathBuf::from(raw_path.trim());
    let warnings = settings::validate_storage_candidate(&candidate, install_root)?;
    let mut current = settings::Settings::load(user_data).unwrap_or_default();
    current.storage_root = Some(candidate);
    current.save(user_data)?;
    Ok(warnings)
}

pub fn build_info(
    user_data: &Path,
    default_storage: &Path,
    layout: &paths::Layout,
    node_version: &str,
) -> serde_json::Value {
    serde_json::json!({
        "phase": "setup",
        "default_storage": default_storage.to_string_lossy(),
        "settings_file": settings::settings_path(user_data).to_string_lossy(),
        "components": components(layout, node_version),
    })
}

/// Honest "bundled components" list: only what actually ships inside this
/// installation. Nothing here is downloaded at setup time.
fn components(layout: &paths::Layout, node_version: &str) -> Vec<serde_json::Value> {
    let manifest = std::fs::read_to_string(&layout.manifest_path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    let env_id = manifest
        .as_ref()
        .and_then(|m| m.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let verified = manifest
        .as_ref()
        .and_then(|m| m.get("verified"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let env_config = std::fs::read_to_string(layout.root.join("desktop").join("env-config.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
    let python_detail = match env_config
        .as_ref()
        .and_then(|c| c.get("pythonMinor"))
        .and_then(|v| v.as_str())
    {
        Some(minor) => format!("{} (embedded, hash-locked packages)", minor),
        None => "embedded, hash-locked packages".to_string(),
    };
    let mut out = vec![
        serde_json::json!({
            "name": "Application environment",
            "detail": format!("{} ({})", env_id, if verified { "hash-verified" } else { "unverified" })
        }),
        serde_json::json!({"name": "Python", "detail": python_detail}),
        serde_json::json!({"name": "Node.js", "detail": node_version}),
        serde_json::json!({"name": "Chromium (Playwright)", "detail": "bundled browser runtime"}),
    ];
    if let Some(count) = locked_package_count(layout) {
        out.push(serde_json::json!({
            "name": "Backend Python packages",
            "detail": format!("{} locked entries", count)
        }));
    }
    out
}

fn locked_package_count(layout: &paths::Layout) -> Option<usize> {
    let file_name = format!("{}.txt", runtime::platform_key());
    for dir in [
        layout.root.join("desktop").join("locks"),
        layout.resources.join("locks"),
    ] {
        if let Ok(text) = std::fs::read_to_string(dir.join(&file_name)) {
            return Some(
                text.lines()
                    .filter(|l| l.contains("==") && !l.trim_start().starts_with('#'))
                    .count(),
            );
        }
    }
    None
}

fn read_request<R: BufRead>(reader: &mut R) -> io::Result<Option<LocalRequest>> {
    let first = read_line(reader, MAX_HEAD_BYTES)?;
    if first.is_empty() {
        return Ok(None);
    }
    let line = String::from_utf8_lossy(&first)
        .trim_end_matches(['\r', '\n'])
        .to_string();
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("").to_string();
    if method.is_empty() || !target.starts_with('/') {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "malformed request line"));
    }
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut total = first.len();
    for _ in 0..MAX_HEAD_LINES {
        let raw = read_line(reader, MAX_HEAD_BYTES)?;
        if raw.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "connection closed inside the headers",
            ));
        }
        total += raw.len();
        if total > MAX_HEAD_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "headers too large"));
        }
        let text = String::from_utf8_lossy(&raw)
            .trim_end_matches(['\r', '\n'])
            .to_string();
        if text.is_empty() {
            if headers
                .iter()
                .any(|(n, _)| n.eq_ignore_ascii_case("transfer-encoding"))
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "chunked bodies are not accepted here",
                ));
            }
            let body_len = headers
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, v)| v.trim().parse::<u64>().ok())
                .unwrap_or(0);
            let path = target.split('?').next().unwrap_or("").to_string();
            return Ok(Some(LocalRequest { method, target, path, headers, body_len }));
        }
        match text.find(':') {
            Some(idx) => {
                let name = text[..idx].trim().to_string();
                let value = text[idx + 1..].trim().to_string();
                if name.is_empty() {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "empty header name"));
                }
                headers.push((name, value));
            }
            None => {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "malformed header line"));
            }
        }
    }
    Err(io::Error::new(io::ErrorKind::InvalidData, "too many header lines"))
}

fn read_line<R: BufRead>(reader: &mut R, cap: usize) -> io::Result<Vec<u8>> {
    let mut buf: Vec<u8> = Vec::new();
    let mut limited = (&mut *reader).take((cap as u64) + 1);
    limited.read_until(b'\n', &mut buf)?;
    if buf.len() > cap {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "header line too long"));
    }
    if !buf.is_empty() && !buf.ends_with(b"\n") {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "unterminated header line"));
    }
    Ok(buf)
}

fn read_body<R: BufRead>(reader: &mut R, len: u64) -> io::Result<Vec<u8>> {
    let mut body = vec![0u8; len as usize];
    reader.read_exact(&mut body)?;
    Ok(body)
}

fn respond<W: Write>(writer: &mut W, code: u16, content_type: &str, body: &[u8]) -> io::Result<()> {
    let reason = match code {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        503 => "Service Unavailable",
        421 => "Misdirected Request",
        403 => "Forbidden",
        401 => "Unauthorized",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: frame-ancestors 'self'\r\nConnection: close\r\n\r\n",
        code,
        reason,
        content_type,
        body.len()
    );
    writer.write_all(head.as_bytes())?;
    writer.write_all(body)?;
    writer.flush()
}

/// Boot-mode fallback served by the proxy before upstream services exist:
/// the progress page for navigations, 503 for API calls and unsafe methods.
pub fn serve_boot<W: Write>(writer: &mut W, method: &str, path: &str) -> io::Result<()> {
    if path == "/api" || path.starts_with("/api/") {
        return respond(
            writer,
            503,
            "text/plain; charset=utf-8",
            b"PELDRUN is still starting. Please wait.\n",
        );
    }
    if method == "GET" || method == "HEAD" {
        return respond(writer, 200, "text/html; charset=utf-8", setup_html().as_bytes());
    }
    respond(
        writer,
        503,
        "text/plain; charset=utf-8",
        b"PELDRUN is still starting. Please wait.\n",
    )
}

fn redirect<W: Write>(writer: &mut W, location: &str) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 302 Found\r\nLocation: {}\r\nCache-Control: no-store\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        location
    );
    writer.write_all(head.as_bytes())?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn scratch(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "peldrun-setup-{}-{}-{}",
            tag,
            std::process::id(),
            n
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn first_run_detection_matrix() {
        let configured = PathBuf::from("/tmp/configured");
        assert!(needs_setup_inner(false, false, false, None, None, false));
        assert!(!needs_setup_inner(false, false, false, None, None, true));
        assert!(!needs_setup_inner(false, false, false, None, Some(&configured), false));
        assert!(!needs_setup_inner(false, false, false, Some(" /tmp/env ".to_string()), None, false));
        assert!(needs_setup_inner(false, false, false, Some("   ".to_string()), None, false));
        assert!(!needs_setup_inner(true, false, false, None, None, false));
        assert!(!needs_setup_inner(false, true, false, None, None, false));
        assert!(!needs_setup_inner(false, false, true, None, None, false));
    }

    #[test]
    fn storage_choice_persists_and_validates() {
        let user_data = scratch("choice");
        let target = scratch("target").join("store");
        let warnings =
            apply_storage_choice(&user_data, target.to_str().unwrap(), None).unwrap();
        assert!(warnings.len() <= 2);
        let loaded = settings::Settings::load(&user_data).unwrap();
        assert_eq!(loaded.storage_root, Some(target));
        assert!(apply_storage_choice(&user_data, "relative/path", None).is_err());
        let _ = std::fs::remove_dir_all(&user_data);
    }

    #[test]
    fn parses_get_request() {
        let raw = b"GET /__peldrun_setup/state HTTP/1.1\r\nHost: 127.0.0.1:13088\r\n\r\n";
        let mut reader = Cursor::new(raw.to_vec());
        let req = read_request(&mut reader).unwrap().unwrap();
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/__peldrun_setup/state");
        assert_eq!(req.body_len, 0);
    }

    #[test]
    fn parses_post_body_and_rejects_chunked() {
        // Build the fixture from the real payload length so the declared
        // Content-Length can never drift from the body again.
        let payload = b"{\"path\":\"D:\\\\x\"}";
        let mut raw = format!(
            "POST /__peldrun_setup/storage HTTP/1.1\r\nHost: 127.0.0.1:13088\r\nContent-Length: {}\r\n\r\n",
            payload.len()
        )
        .into_bytes();
        raw.extend_from_slice(payload);
        let mut reader = Cursor::new(raw);
        let req = read_request(&mut reader).unwrap().unwrap();
        assert_eq!(req.body_len, payload.len() as u64);
        let body = read_body(&mut reader, req.body_len).unwrap();
        assert_eq!(body, payload);
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value.get("path").and_then(|v| v.as_str()), Some("D:\\x"));

        let chunked = b"POST /x HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n";
        let mut reader = Cursor::new(chunked.to_vec());
        assert!(read_request(&mut reader).is_err());
    }
}
