// desktop/launcher/src/security.rs
// Local session security (plan section 3), enforced at the proxy per D1-C.
//
// Threat model:
//   * A remote page must not drive the local services even though the browser
//     can reach loopback: Origin is compared exactly, and unsafe methods must
//     carry an allowed Origin.
//   * DNS rebinding resolves an attacker hostname to 127.0.0.1: the Host check
//     rejects it because the authority is not an allowed loopback authority.
//   * The session token never appears in a URL, a log line, or a forwarded
//     header. Only a single-use bootstrap ticket is placed in a URL, and it is
//     exchanged for an HttpOnly cookie on the first navigation.
//   * Milestone 4: the one-time bootstrap ticket is rotatable so the IPC
//     handoff can issue a fresh URL to a second launcher without ever reusing
//     a captured one.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

pub const COOKIE_NAME: &str = "__peldrun_session";
// Shared secret between the proxy and the backend's injected ASGI guard.
// It never reaches the browser and is never logged.
pub const INTERNAL_HEADER: &str = "x-peldrun-internal";
pub const BOOTSTRAP_PATH: &str = "/__peldrun_bootstrap";
// Long enough to survive a slow first launch (dev-mode route compilation),
// and single use anyway: it is consumed on the first navigation.
const TICKET_TTL_SECS: u64 = 600;
// The token rotates on every launcher run; the cookie only needs to survive a
// browser restart within the same run.
const COOKIE_MAX_AGE_SECS: u64 = 86_400;

pub enum Decision {
    Allow,
    Bootstrap,
    Reject(u16, &'static str),
}

pub struct Session {
    token: String,
    // Mutable so the IPC server can rotate the one-time bootstrap ticket
    // every time it hands a URL to a second launcher. A captured URL must
    // not produce a second valid bootstrap.
    ticket: std::sync::Mutex<String>,
    internal_token: String,
    ticket_used: AtomicBool,
    ticket_started: std::sync::Mutex<Instant>,
    public_port: u16,
}

fn random_hex(bytes: usize) -> Result<String, String> {
    let mut buf = vec![0u8; bytes];
    getrandom::getrandom(&mut buf)
        .map_err(|e| format!("Cannot read the OS random source: {}", e))?;
    let mut out = String::with_capacity(bytes * 2);
    for byte in buf {
        out.push_str(&format!("{:02x}", byte));
    }
    Ok(out)
}

/// 32-byte hex token for non-secret-but-random uses (currently: the IPC
/// server's per-launch activation token). CSPRNG-backed, same source as
/// the session token. Never logs its value. Module-level: a stateless
/// utility that never touches a Session instance.
pub fn random_token() -> Result<String, String> {
    random_hex(32)
}

// Length-independent, branch-free comparison for secrets.
fn secret_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn query_param<'a>(target: &'a str, key: &str) -> Option<&'a str> {
    let query = target.split_once('?').map(|(_, q)| q)?;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(v);
            }
        }
    }
    None
}

fn cookie_value(headers: &[(String, String)], name: &str) -> Option<String> {
    for (header_name, value) in headers {
        if !header_name.eq_ignore_ascii_case("cookie") {
            continue;
        }
        for pair in value.split(';') {
            let pair = pair.trim();
            if let Some((k, v)) = pair.split_once('=') {
                if k.trim() == name {
                    return Some(v.trim().to_string());
                }
            }
        }
    }
    None
}

// Exact authority comparison. Anything carrying userinfo, a path or a query is
// rejected outright instead of being "cleaned up".
fn host_allowed(host: &str, port: u16) -> bool {
    let host = host.trim();
    if host.contains('@') || host.contains('/') || host.contains('\\') {
        return false;
    }
    let lower = host.to_ascii_lowercase();
    lower == format!("127.0.0.1:{}", port) || lower == format!("localhost:{}", port)
}

// Origin must be a bare scheme + authority, never "null" (opaque origin).
fn origin_allowed(origin: &str, port: u16) -> bool {
    let origin = origin.trim();
    if origin.is_empty() || origin.eq_ignore_ascii_case("null") {
        return false;
    }
    let rest = match origin.strip_prefix("http://") {
        Some(rest) => rest,
        None => return false,
    };
    if rest.contains('/') || rest.contains('?') || rest.contains('#') || rest.contains('@') {
        return false;
    }
    let lower = rest.to_ascii_lowercase();
    lower == format!("127.0.0.1:{}", port) || lower == format!("localhost:{}", port)
}

impl Session {
    pub fn new(public_port: u16) -> Result<Self, String> {
        Ok(Self {
            token: random_hex(32)?,
            ticket: std::sync::Mutex::new(random_hex(32)?),
            internal_token: random_hex(32)?,
            ticket_used: AtomicBool::new(false),
            ticket_started: std::sync::Mutex::new(Instant::now()),
            public_port,
        })
    }

    // Used only to hand the browser to the OS. Never print this value.
    pub fn bootstrap_url(&self) -> String {
        let ticket = self.ticket.lock().unwrap().clone();
        format!(
            "http://127.0.0.1:{}{}?ticket={}",
            self.public_port, BOOTSTRAP_PATH, ticket
        )
    }

    /// True once the one-time bootstrap ticket has been exchanged for the
    /// session cookie. Callers that open the browser again afterwards must
    /// use the plain app URL: the cookie already authenticates that browser.
    pub fn ticket_consumed(&self) -> bool {
        self.ticket_used.load(Ordering::SeqCst)
    }

    /// Mint a bootstrap URL for an explicit Open / second-launch handoff.
    /// A still-live ticket (unused and within TTL) is reused so a pending
    /// first-boot navigation is never invalidated — this is what avoids the
    /// old "403 on activation" race. Once consumed or expired, a fresh
    /// single-use ticket is issued and the consumed flag is reset. The
    /// session cookie token is never touched, so browsers that already hold
    /// a valid cookie keep working.
    pub fn issue_bootstrap_url(&self) -> Result<String, String> {
        let mut ticket = self
            .ticket
            .lock()
            .map_err(|_| "ticket lock poisoned".to_string())?;
        let mut started = self
            .ticket_started
            .lock()
            .map_err(|_| "ticket clock lock poisoned".to_string())?;
        let live = !self.ticket_used.load(Ordering::SeqCst)
            && started.elapsed().as_secs() <= TICKET_TTL_SECS;
        if !live {
            *ticket = random_hex(32)?;
            *started = Instant::now();
            self.ticket_used.store(false, Ordering::SeqCst);
        }
        Ok(format!(
            "http://127.0.0.1:{}{}?ticket={}",
            self.public_port, BOOTSTRAP_PATH, *ticket
        ))
    }

    pub fn set_cookie(&self) -> String {
        format!(
            "{}={}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}",
            COOKIE_NAME, self.token, COOKIE_MAX_AGE_SECS
        )
    }

    // For the launcher's own readiness probes, which have no browser cookie.
    pub fn cookie_header(&self) -> String {
        format!("{}={}", COOKIE_NAME, self.token)
    }

    pub fn internal_token(&self) -> &str {
        &self.internal_token
    }

    // CRLF-terminated header line, ready to append to a forwarded request.
    pub fn internal_header_line(&self) -> String {
        format!("{}: {}\r\n", INTERNAL_HEADER, self.internal_token)
    }

    pub fn check(&self, method: &str, target: &str, headers: &[(String, String)]) -> Decision {
        // 1. Host allowlist defeats DNS rebinding.
        match header(headers, "host") {
            Some(host) if host_allowed(host, self.public_port) => {}
            _ => return Decision::Reject(421, "Misdirected Request"),
        }

        // 2. Any Origin present must be ours. This also kills cross-origin
        //    preflights, so no CORS permission is ever granted.
        if let Some(origin) = header(headers, "origin") {
            if !origin_allowed(origin, self.public_port) {
                return Decision::Reject(403, "Forbidden");
            }
        }

        // 3. Unsafe methods require an allowed Origin (CSRF defence).
        let safe = method == "GET" || method == "HEAD" || method == "OPTIONS";
        if !safe {
            match header(headers, "origin") {
                Some(origin) if origin_allowed(origin, self.public_port) => {}
                _ => return Decision::Reject(403, "Forbidden"),
            }
        }

        let path = target.split('?').next().unwrap_or("");

        // 4. One-time bootstrap exchange.
        if path == BOOTSTRAP_PATH {
            if method != "GET" {
                return Decision::Reject(405, "Method Not Allowed");
            }
            // Hold both locks through the compare-exchange so a concurrent
            // issue_bootstrap_url() cannot rotate the ticket mid-check. Lock
            // order (ticket then started) matches issue_bootstrap_url().
            let current_ticket = match self.ticket.lock() {
                Ok(g) => g,
                Err(_) => return Decision::Reject(500, "Internal Server Error"),
            };
            let started = match self.ticket_started.lock() {
                Ok(g) => g,
                Err(_) => return Decision::Reject(500, "Internal Server Error"),
            };
            let fresh = started.elapsed().as_secs() <= TICKET_TTL_SECS;
            let matches = match query_param(target, "ticket") {
                Some(ticket) => secret_eq(ticket, current_ticket.as_str()),
                None => false,
            };
            if !fresh || !matches {
                return Decision::Reject(403, "Forbidden");
            }
            // Exactly one winner, even with concurrent requests.
            if self
                .ticket_used
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                return Decision::Reject(403, "Forbidden");
            }
            return Decision::Bootstrap;
        }

        // 5. Everything else needs the session cookie.
        match cookie_value(headers, COOKIE_NAME) {
            Some(value) if secret_eq(&value, &self.token) => Decision::Allow,
            _ => Decision::Reject(401, "Unauthorized"),
        }
    }
}
