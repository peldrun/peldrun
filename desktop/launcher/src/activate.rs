// desktop/launcher/src/activate.rs
// Local-only IPC for single-instance handoff (Milestone 4).
//
// When a second PELDRUN launcher is started while one is already running,
// the second process becomes a thin activation client:
//
//   1. Read the IPC endpoint (port + one-shot token) from the user data
//      directory, where the primary wrote them at startup.
//   2. Connect over 127.0.0.1, present the token, ask for a fresh bootstrap
//      URL.
//   3. The primary rotates its one-time bootstrap ticket, answers with the
//      new URL, and the client opens it in the default browser.
//   4. The client exits with code 0: no splash, no second proxy, no
//      duplicate services, no user-visible error.
//
// Protocol (text, one request, one reply, newline-terminated):
//
//   -> ACTIVATE <token>\n
//   <- OK <bootstrap_url>\n       primary is Running, ticket rotated
//   <- BOOTING\n                   primary is still Starting
//   <- ERROR <detail>\n            any other failure
//
// Security properties:
//
//   * The TCP listener binds 127.0.0.1 only, so the endpoint is unreachable
//     from the network.
//   * The activation token is a fresh 32-byte CSPRNG value per launcher run.
//     It lives only in RAM on the primary side and in the IPC file; it never
//     reaches the browser, a log line, or a forwarded HTTP header.
//   * The IPC file inherits the OS ACL of the per-user PELDRUN directory, so
//     only the owning account (and administrators) can read it.
//   * The bootstrap ticket inside the returned URL is single-use. A fresh
//     ticket is issued once the previous one is consumed (a live ticket is
//     reused), so a captured exchange cannot yield a second valid login.
//   * A remote web page cannot participate: it cannot read the IPC file and
//     a cross-origin fetch to 127.0.0.1 is blocked by the browser.
//
// Outcomes the caller must distinguish:
//
//   Success      browser was opened; exit with code 0.
//   Booting      a primary exists but is not yet Running; tell the user to
//                wait a moment and try again, then exit with code 0.
//   NoInstance   no primary could be reached; the caller MUST continue as the
//                primary instance and start all services itself. A stale IPC
//                file after a crash is covered by this case.
//   Failed(..)   the primary answered with an error; surface it.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::security::Session;
use crate::status::{Phase, Reporter};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const READ_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);

/// Outcome of a handoff attempt from a second launcher process.
#[derive(Debug)]
pub enum Activation {
    Success,
    Booting,
    NoInstance,
    Failed(String),
}

fn ipc_path(user_data: &Path) -> PathBuf {
    user_data.join("launcher.ipc.json")
}

/// Read the IPC endpoint and token left by the primary instance. Returns
/// None when the file is missing, unreadable, malformed, or refers to a
/// non-loopback address (which would violate the local-only invariant).
fn read_ipc(user_data: &Path) -> Option<(SocketAddr, String)> {
    let text = std::fs::read_to_string(ipc_path(user_data)).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let endpoint: SocketAddr = value.get("endpoint")?.as_str()?.parse().ok()?;
    if !endpoint.ip().is_loopback() {
        // Refuse to talk to a non-loopback endpoint even if the file somehow
        // points at one: the security model is local-only.
        return None;
    }
    let token = value.get("token")?.as_str()?.to_string();
    Some((endpoint, token))
}

/// Write the IPC file atomically (temp file + rename) so a reader never
/// observes a half-written JSON document. The file lives alongside the
/// single-instance lock; a stale copy after a crash is harmless because the
/// OS mutex is gone, so the next launcher becomes the primary and overwrites.
fn write_ipc(user_data: &Path, endpoint: SocketAddr, token: &str, pid: u32) -> Result<(), String> {
    let payload = serde_json::json!({
        "endpoint": endpoint.to_string(),
        "token": token,
        "pid": pid,
    });
    let path = ipc_path(user_data);
    let tmp = path.with_extension("ipc.json.tmp");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Cannot create {}: {}", parent.display(), e))?;
    }
    std::fs::write(&tmp, payload.to_string())
        .map_err(|e| format!("Cannot write {}: {}", tmp.display(), e))?;
    std::fs::rename(&tmp, &path)
        .map_err(|e| format!("Cannot commit {}: {}", path.display(), e))?;
    Ok(())
}

/// Spawned by the primary instance once, before service supervision starts.
/// Binds a TCP listener on an OS-assigned loopback port, writes its endpoint
/// to the IPC file, and starts a background thread that answers ACTIVATE
/// requests until the primary shuts down.
pub fn start_server(
    user_data: &Path,
    session: Arc<Session>,
    reporter: Arc<Reporter>,
) -> Result<IpcServer, String> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|e| format!("Cannot bind the activation listener: {}", e))?;
    let local: SocketAddr = listener
        .local_addr()
        .map_err(|e| format!("Cannot read the activation listener port: {}", e))?;
    listener
        .set_nonblocking(false)
        .map_err(|e| format!("Cannot configure the activation listener: {}", e))?;

    let ipc_token = crate::security::random_token()?;
    write_ipc(user_data, local, &ipc_token, std::process::id())?;

    let shutdown = Arc::new(AtomicBool::new(false));
    let flag = shutdown.clone();
    let path_for_cleanup = ipc_path(user_data);
    thread::Builder::new()
        .name("peldrun-activate".into())
        .spawn(move || {
            serve_loop(listener, ipc_token, session, reporter, flag);
            let _ = std::fs::remove_file(path_for_cleanup);
        })
        .map_err(|e| format!("Cannot spawn the activation server thread: {}", e))?;

    Ok(IpcServer {
        shutdown,
        path: ipc_path(user_data),
        _local: local,
    })
}

/// RAII handle owned by the primary instance. Dropping it signals the server
/// thread to exit and removes the IPC file.
pub struct IpcServer {
    shutdown: Arc<AtomicBool>,
    path: PathBuf,
    _local: SocketAddr,
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = std::fs::remove_file(&self.path);
    }
}

enum Answer {
    Ok(String),
    Booting,
    Error(String),
}

fn serve_loop(
    listener: TcpListener,
    ipc_token: String,
    session: Arc<Session>,
    reporter: Arc<Reporter>,
    shutdown: Arc<AtomicBool>,
) {
    loop {
        match listener.accept() {
            Ok((stream, _peer)) => {
                let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
                let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
                let answer = handle_connection(&stream, &ipc_token, &session, &reporter);
                let _ = reply(&stream, &answer);
            }
            Err(_) if shutdown.load(Ordering::SeqCst) => return,
            Err(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn handle_connection(
    stream: &TcpStream,
    ipc_token: &str,
    session: &Arc<Session>,
    reporter: &Arc<Reporter>,
) -> Answer {
    let mut line = String::new();
    let mut reader = BufReader::new(stream);
    match reader.read_line(&mut line) {
        Ok(0) => return Answer::Error("empty request".into()),
        Ok(_) => {}
        Err(e) => return Answer::Error(format!("read failed: {}", e)),
    }
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let (verb, rest) = match trimmed.split_once(' ') {
        Some((v, r)) => (v, r.trim()),
        None => (trimmed, ""),
    };
    if verb != "ACTIVATE" {
        return Answer::Error(format!("unknown verb: {:?}", verb));
    }
    if !constant_time_eq(rest.as_bytes(), ipc_token.as_bytes()) {
        return Answer::Error("invalid activation token".into());
    }
    match reporter.snapshot().phase {
        // Issue a bootstrap URL so a browser without the session cookie (a new
        // browser, or cookies cleared) can log in again without a restart. A
        // valid existing cookie is unaffected: the session token never changes.
        Phase::Running => match session.issue_bootstrap_url() {
            Ok(url) => Answer::Ok(url),
            Err(e) => Answer::Error(format!("cannot issue bootstrap ticket: {}", e)),
        },
        Phase::Starting => Answer::Booting,
        other => Answer::Error(format!(
            "primary is not accepting activations (phase: {})",
            other.key()
        )),
    }
}

fn reply(stream: &TcpStream, answer: &Answer) -> Result<(), std::io::Error> {
    let line = match answer {
        Answer::Ok(url) => format!("OK {}\n", url),
        Answer::Booting => "BOOTING\n".to_string(),
        Answer::Error(msg) => format!("ERROR {}\n", msg),
    };
    let mut w = stream;
    w.write_all(line.as_bytes())?;
    w.flush()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// Called by a SECOND launcher process. Returns an Activation describing
/// what the primary said (or NoInstance when no primary was reachable,
/// which the caller must treat as "become the primary").
pub fn try_activate(user_data: &Path) -> Activation {
    let (addr, ipc_token) = match read_ipc(user_data) {
        Some(pair) => pair,
        None => return Activation::NoInstance,
    };

    let mut stream = match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
        Ok(s) => s,
        Err(_) => return Activation::NoInstance,
    };
    let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));

    let request = format!("ACTIVATE {}\n", ipc_token);
    if stream.write_all(request.as_bytes()).is_err() || stream.flush().is_err() {
        return Activation::NoInstance;
    }

    let mut line = String::new();
    let mut reader = BufReader::new(&mut stream);
    if reader.read_line(&mut line).is_err() {
        return Activation::Failed("no reply from the running PELDRUN".into());
    }
    let trimmed = line.trim_end_matches(['\r', '\n']);

    match trimmed.split_once(' ') {
        Some(("OK", url)) => match crate::open_browser(url) {
            Ok(()) => Activation::Success,
            Err(e) => Activation::Failed(e),
        },
        Some(("ERROR", detail)) => Activation::Failed(detail.to_string()),
        _ if trimmed == "BOOTING" => Activation::Booting,
        Some(("BOOTING", _)) => Activation::Booting,
        _ => Activation::Failed(format!("unexpected reply: {:?}", trimmed)),
    }
}
