// desktop/launcher/src/probe.rs
// Minimal HTTP probing and readiness waiting (std only, no HTTP client crate).

use std::io::{BufRead, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::Child;
use std::thread;
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_millis(500);

// Issue a single GET and return the HTTP status code, if the server answered.
// extra_headers must already be CRLF-terminated lines, or an empty string.
// Uses BufReader to robustly parse headers line-by-line, avoiding failures
// from fragmented TCP packets or slow/large Dev Server responses.
pub fn status_with_headers(
    addr: SocketAddr,
    path: &str,
    read_timeout: Duration,
    extra_headers: &str,
) -> Option<u16> {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).ok()?;
    stream.set_read_timeout(Some(read_timeout)).ok()?;
    stream.set_write_timeout(Some(Duration::from_secs(5))).ok()?;
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n{}\r\n",
        path, addr, extra_headers
    );
    stream.write_all(request.as_bytes()).ok()?;

    // Wrap in BufReader for safe, line-by-line header parsing.
    let mut reader = std::io::BufReader::new(stream);
    let mut first_line = String::new();

    // 1. Read the HTTP status line.
    reader.read_line(&mut first_line).ok()?;
    let mut parts = first_line.split_whitespace();
    parts.next()?; // Skip HTTP version token (e.g., "HTTP/1.1")
    let code = parts.next()?.parse::<u16>().ok()?;

    // 2. Read remaining headers until we hit an empty line (\r\n\r\n).
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break, // EOF reached
            Ok(_) => {
                if line.trim().is_empty() {
                    break; // End of headers
                }
            }
            Err(_) => break,
        }
    }

    // 3. Drain the response body to prevent RST on close.
    // We sent Connection: close; closing with unread data makes the OS emit RST,
    // which the peer logs as a spurious connection-reset error.
    let mut stream = reader.into_inner();
    let mut drained: u64 = 0;
    let mut buf = [0u8; 4096];
    while drained < 4 * 1024 * 1024 {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(got) => drained += got as u64,
            Err(_) => break,
        }
    }

    Some(code)
}

// Poll until the service answers acceptably, or fail with a diagnostic.
// Stable internal probe contract; the parameter list mirrors the readiness
// checks performed here. Grouping into a struct is tracked for the test phase.
#[allow(clippy::too_many_arguments)]
pub fn wait_ready(
    name: &str,
    child: &mut Child,
    addr: SocketAddr,
    path: &str,
    accept: impl Fn(u16) -> bool,
    timeout: Duration,
    read_timeout: Duration,
    log_path: &Path,
) -> Result<Duration, String> {
    wait_ready_with_headers(name, child, addr, path, accept, timeout, read_timeout, log_path, "")
}

// Same wait loop, with extra request headers for services behind a guard.
// The child is checked on every iteration so a crash is reported immediately
// instead of waiting for the full timeout.
// Same rationale as wait_ready: stable internal contract; refactoring the
// signature would churn every call site without behavioural benefit.
#[allow(clippy::too_many_arguments)]
pub fn wait_ready_with_headers(
    name: &str,
    child: &mut Child,
    addr: SocketAddr,
    path: &str,
    accept: impl Fn(u16) -> bool,
    timeout: Duration,
    read_timeout: Duration,
    log_path: &Path,
    extra_headers: &str,
) -> Result<Duration, String> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Some(exit) = child.try_wait().map_err(|e| e.to_string())? {
            return Err(format!(
                "{} exited before becoming ready ({}). See log: {}",
                name,
                exit,
                log_path.display()
            ));
        }
        if let Some(code) = status_with_headers(addr, path, read_timeout, extra_headers) {
            if accept(code) {
                return Ok(start.elapsed());
            }
        }
        thread::sleep(POLL_INTERVAL);
    }
    Err(format!(
        "Timed out waiting for {} at http://{}{}. See log: {}",
        name,
        addr,
        path,
        log_path.display()
    ))
}
