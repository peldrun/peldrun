// desktop/launcher/src/main.rs
// PELDRUN Launcher - Milestone 3 (decision D1, Option C).
//
// One stable public origin (http://127.0.0.1:13088) owned by this process, with
// a loopback reverse proxy in front of two services on dynamic internal ports:
//   /api and /api/*  -> backend
//   everything else  -> frontend
//
// Frontend mode is auto-detected:
//   - desktop/build/frontend/server.js present -> production standalone server
//   - otherwise                                -> Next.js dev server
//
// Storage root resolution:
//   1. PELDRUN_STORAGE_ROOT environment override (explicit opt-in)
//   2. per-OS user data directory: <userData>/PELDRUN/peldrun-home/storage
//
// Runtimes are resolved from the environment manifest (env.json) written by
// prepare-env.mjs. Packaged builds never fall back to system interpreters (D2).
//
// Children are contained by a Job Object on Windows and by process groups on
// POSIX, so a force-killed launcher cannot orphan the services.

mod job;
mod paths;
mod ports;
mod probe;
mod proxy;
mod runtime;
mod security;
mod services;
mod single_instance;
mod status;
mod ui;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use services::{spawn_service, stop_all, Service};

const PUBLIC_PORT: u16 = 13088;
const FRONTEND_ATTEMPTS: usize = 3;

#[derive(Clone, Copy)]
enum FrontendMode {
    Standalone,
    Development,
}

fn ok(msg: &str) {
    println!("[OK]   {}", msg);
}

// Owns every child we create. Cleanup is guaranteed on ANY exit path,
// including early returns and errors, because Drop always runs.
struct Supervisor {
    services: Vec<Service>,
    job: job::ProcessJob,
}

impl Supervisor {
    fn new() -> Result<Self, String> {
        Ok(Self {
            services: Vec::new(),
            job: job::ProcessJob::new()?,
        })
    }

    fn start(
        &mut self,
        name: &'static str,
        command: &mut Command,
        log_dir: &Path,
    ) -> Result<usize, String> {
        let mut service = spawn_service(name, command, log_dir)?;
        if let Err(message) = self.job.assign(&service.child) {
            // An uncontained child can outlive a force-killed launcher, so this
            // is fatal by default. PELDRUN_ALLOW_UNCONTAINED=1 is a development
            // escape hatch for sandboxes with restricted parent jobs.
            if !matches!(std::env::var("PELDRUN_ALLOW_UNCONTAINED").as_deref(), Ok("1")) {
                stop_all(std::slice::from_mut(&mut service));
                return Err(format!(
                    "{} could not be contained by the launcher job: {}. Set PELDRUN_ALLOW_UNCONTAINED=1 to run uncontained (development only).",
                    name, message
                ));
            }
            println!(
                "[WARN] {} is not contained by the launcher job: {} (PELDRUN_ALLOW_UNCONTAINED=1)",
                name, message
            );
        }
        ok(&format!("{} started (pid {})", name, service.child.id()));
        self.services.push(service);
        Ok(self.services.len() - 1)
    }

    // Drop a failed attempt so it is not stopped twice and indices stay stable.
    fn discard(&mut self, index: usize) {
        if index < self.services.len() {
            let mut service = self.services.remove(index);
            stop_all(std::slice::from_mut(&mut service));
        }
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        stop_all(&mut self.services);
    }
}


// Per-OS user data root, equivalent to Electron's app.getPath("userData")
// for the PELDRUN product name.
fn user_data_dir() -> Result<PathBuf, String> {
    if cfg!(windows) {
        let appdata = std::env::var("APPDATA")
            .map_err(|_| "APPDATA is not set; cannot resolve the user data directory.".to_string())?;
        Ok(PathBuf::from(appdata).join("PELDRUN"))
    } else if cfg!(target_os = "macos") {
        let home = std::env::var("HOME").map_err(|_| "HOME is not set.".to_string())?;
        Ok(PathBuf::from(home).join("Library").join("Application Support").join("PELDRUN"))
    } else {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg.trim().is_empty() {
                return Ok(PathBuf::from(xdg).join("PELDRUN"));
            }
        }
        let home = std::env::var("HOME").map_err(|_| "HOME is not set.".to_string())?;
        Ok(PathBuf::from(home).join(".config").join("PELDRUN"))
    }
}

// An explicit override always wins, so existing data can be inspected without
// copying it. Never point two running instances at the same storage root:
// concurrent writers can corrupt the SQLite databases.
fn resolve_storage_root() -> Result<PathBuf, String> {
    if let Ok(value) = std::env::var("PELDRUN_STORAGE_ROOT") {
        if !value.trim().is_empty() {
            return Ok(PathBuf::from(value.trim()));
        }
    }
    Ok(user_data_dir()?.join("peldrun-home").join("storage"))
}



// The backend binds an OS-assigned port itself and reports it through a file,
// which removes any port reservation race.
//
// The ASGI guard below is injected by the launcher, not by the repository: it
// rejects any request that did not come through the launcher proxy, so a local
// process cannot bypass the session checks by dialling the internal port.
fn backend_command(
    backend_dir: &Path,
    python: &Path,
    storage: &Path,
    browsers: &Path,
    port_file: &Path,
    internal_token: &str,
) -> Command {
    let mut lines: Vec<String> = Vec::new();
    lines.push("import asyncio, os, socket, uvicorn".to_string());
    if cfg!(windows) {
        lines.push("asyncio.set_event_loop_policy(asyncio.WindowsProactorEventLoopPolicy())".to_string());
    }
    lines.push("sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)".to_string());
    lines.push("sock.bind(('127.0.0.1', 0))".to_string());
    lines.push("port = sock.getsockname()[1]".to_string());
    lines.push("sock.listen(2048)".to_string());
    lines.push("with open(os.environ['PELDRUN_PORT_FILE'], 'w', encoding='utf-8') as fh:".to_string());
    lines.push("    fh.write(str(port))".to_string());
    lines.push("from omweb.main import app as _app".to_string());
    lines.push("_TOKEN = os.environ['PELDRUN_INTERNAL_TOKEN'].encode('utf-8')".to_string());
    lines.push("class _Guard:".to_string());
    lines.push("    def __init__(self, app):".to_string());
    lines.push("        self.app = app".to_string());
    lines.push("    async def __call__(self, scope, receive, send):".to_string());
    lines.push("        if scope['type'] == 'lifespan':".to_string());
    lines.push("            await self.app(scope, receive, send)".to_string());
    lines.push("            return".to_string());
    lines.push("        headers = scope.get('headers') or []".to_string());
    lines.push("        ok = any(n == b'x-peldrun-internal' and v == _TOKEN for n, v in headers)".to_string());
    lines.push("        if not ok:".to_string());
    lines.push("            if scope['type'] == 'websocket':".to_string());
    lines.push("                await send({'type': 'websocket.close', 'code': 1008})".to_string());
    lines.push("                return".to_string());
    lines.push("            body = b'403 Forbidden: PELDRUN internal guard, missing launcher token'".to_string());
    lines.push("            await send({'type': 'http.response.start', 'status': 403, 'headers': [(b'content-type', b'text/plain; charset=utf-8'), (b'content-length', str(len(body)).encode('ascii'))]})".to_string());
    lines.push("            await send({'type': 'http.response.body', 'body': body})".to_string());
    lines.push("            return".to_string());
    lines.push("        await self.app(scope, receive, send)".to_string());
    lines.push("config = uvicorn.Config(_Guard(_app), log_level='info', interface='asgi3')".to_string());
    lines.push("uvicorn.Server(config).run(sockets=[sock])".to_string());
    let code = format!("{}\n", lines.join("\n"));

    let mut cmd = Command::new(python);
    cmd.arg("-c")
        .arg(code)
        .current_dir(backend_dir)
        // Isolation: never let user-site or foreign Python config leak in.
        .env_remove("PYTHONPATH")
        .env_remove("PYTHONHOME")
        .env_remove("VIRTUAL_ENV")
        .env("PYTHONNOUSERSITE", "1")
        .env("PYTHONUTF8", "1")
        .env("PYTHONUNBUFFERED", "1")
        .env("PELDRUN_STORAGE_ROOT", storage)
        .env("PLAYWRIGHT_BROWSERS_PATH", browsers)
        .env("PELDRUN_PORT_FILE", port_file)
        .env("PELDRUN_INTERNAL_TOKEN", internal_token)
        // Backend-generated absolute URLs (image-proxy gallery links in tool
        // output) must target the stable public origin, never the dynamic
        // internal port or a legacy development port. The browser holds the
        // session cookie for this origin, so gallery requests authenticate.
        .env("PELDRUN_PROXY_BASE", format!("http://127.0.0.1:{}", PUBLIC_PORT));
    cmd
}

fn frontend_command(
    layout: &paths::Layout,
    node: &Path,
    mode: FrontendMode,
    port: u16,
    backend_port: u16,
) -> Command {
    let backend_url = format!("http://127.0.0.1:{}", backend_port);
    let mut cmd = Command::new(node);
    match mode {
        FrontendMode::Standalone => {
            let dir = layout.frontend_standalone_dir.clone();
            cmd.arg(dir.join("server.js"))
                .current_dir(&dir)
                .env("NODE_ENV", "production")
                .env("PORT", port.to_string())
                .env("HOSTNAME", "127.0.0.1")
                .env("NEXT_TELEMETRY_DISABLED", "1")
                // The proxy intercepts /api, but server-side fetches may still
                // read this variable at runtime.
                .env("PELDRUN_BACKEND_URL", backend_url);
        }
        FrontendMode::Development => {
            let dir = layout
                .frontend_dev_dir
                .clone()
                .expect("development frontend dir exists only in development mode");
            cmd.arg(dir.join("node_modules").join("next").join("dist").join("bin").join("next"))
                .arg("dev")
                .arg("-p")
                .arg(port.to_string())
                .arg("-H")
                .arg("127.0.0.1")
                .current_dir(&dir)
                .env("NEXT_TELEMETRY_DISABLED", "1")
                .env("PELDRUN_BACKEND_URL", backend_url);
        }
    }
    cmd
}

// Open the default browser. Only a loopback URL is ever passed here.
//
// The URL carries the one-time bootstrap ticket, so it must never appear in an
// error message or a log line. Windows uses ShellExecuteW directly: no
// intermediate cmd.exe process and no shell parsing of the query string.
const BROWSER_HINT: &str =
    "Could not open the default browser automatically. Open the PELDRUN address shown above manually.";

#[cfg(windows)]
fn open_browser(url: &str) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let operation = wide("open");
    let target = wide(url);
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecute returns a value above 32 on success; anything else is an error.
    if result as isize > 32 {
        Ok(())
    } else {
        Err(BROWSER_HINT.to_string())
    }
}

#[cfg(not(windows))]
fn open_browser(url: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(not(target_os = "macos"))]
    let program = "xdg-open";

    let status = Command::new(program)
        .arg(url)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    match status {
        Ok(s) if s.success() => Ok(()),
        _ => Err(BROWSER_HINT.to_string()),
    }
}

fn run(reporter: std::sync::Arc<status::Reporter>) -> Result<(), String> {
    println!("PELDRUN Launcher - milestone 3 (public origin + reverse proxy)");

    // Single instance. The OS releases this guard when the process dies, even
    // on a force kill, so a crashed run can never block the next launch.
    // NOTE: bind to a named variable, not `_`, or the guard drops immediately.
    let user_data = user_data_dir()?;
    // Ok(None) means another launcher owns this session. Nothing has been
    // spawned yet, so exiting here needs no cleanup, and a second launch is
    // a normal user action, not a failure (WP4-4: handoff replaces this exit).
    let _instance_guard = match single_instance::acquire(&user_data)? {
        Some(guard) => guard,
        None => {
            ok("PELDRUN is already running in this session; no second copy was started.");
            std::process::exit(0);
        }
    };

    reporter.stage(status::Stage::CheckingInstallation);
    let layout = paths::Layout::discover(&user_data)?;
    reporter.set_status_file(layout.state_dir.join("status.json"));
    ok(&format!("Mode: {} (root: {})", layout.mode.label(), layout.root.display()));
    ok(&format!("Resources: {}", layout.resources.display()));

    reporter.stage(status::Stage::VerifyingIntegrity);
    let rt = runtime::resolve(&layout)?;
    reporter.stage(status::Stage::PreparingPython);
    let python = rt.python.clone();
    reporter.stage(status::Stage::PreparingNode);
    let node = rt.node.clone();
    ok(&format!("Python runtime: {}", python.display()));

    if !layout.backend_dir.join("omweb").join("main.py").is_file() {
        return Err(format!(
            "backend/omweb/main.py not found under {}",
            layout.backend_dir.display()
        ));
    }
    ok("Backend source found");
    ok(&format!("Node runtime {} at {}", rt.node_version, node.display()));

    let standalone = layout.frontend_standalone_dir.join("server.js");
    let dev_bin = layout.frontend_dev_bin();
    let mode = if standalone.is_file() {
        FrontendMode::Standalone
    } else if dev_bin.as_ref().is_some_and(|p| p.is_file()) {
        FrontendMode::Development
    } else {
        return Err("Frontend not found. Run 'npm ci' in frontend/, or build the standalone server.".to_string());
    };
    ok(match mode {
        FrontendMode::Standalone => "Frontend mode: production standalone",
        FrontendMode::Development => "Frontend mode: development (next dev)",
    });

    // Claim the public origin before starting anything: it cannot move.
    let public_listener = ports::bind_public(PUBLIC_PORT)?;
    let public_addr = SocketAddr::from((ports::LOOPBACK, PUBLIC_PORT));
    let app_url = format!("http://127.0.0.1:{}", PUBLIC_PORT);
    ok(&format!("Public origin reserved: {}", app_url));

    // One strong session token per run, plus a separate one-time bootstrap
    // ticket. Neither value is ever logged.
    let session = std::sync::Arc::new(security::Session::new(PUBLIC_PORT)?);
    ok("Local session token generated (value is never logged)");

    // Explicit test hook (never set by installers): hand the session cookie
    // and the one-time bootstrap URL to a local test harness through a file.
    // Deliberate opt-in secret-at-rest tradeoff for repeatable security tests;
    // the remote threat model is unchanged (a remote page cannot read local
    // files). The harness deletes the file promptly after reading it.
    if let Ok(path) = std::env::var("PELDRUN_TEST_SECRETS_FILE") {
        if !path.trim().is_empty() {
            let payload = serde_json::json!({
                "cookie_header": session.cookie_header(),
                "bootstrap_url": session.bootstrap_url(),
            });
            std::fs::write(path.trim(), payload.to_string())
                .map_err(|e| format!("Cannot write test secrets file: {}", e))?;
            println!(
                "[WARN] PELDRUN_TEST_SECRETS_FILE is set: session secrets written to {} (test mode only).",
                path.trim()
            );
        }
    }

    let storage = resolve_storage_root()?;
    std::fs::create_dir_all(&storage)
        .map_err(|e| format!("Cannot create storage dir {}: {}", storage.display(), e))?;
    ok(&format!("Storage root: {}", storage.display()));

    // Scratch space: repository workspace in development (keeps the recorded
    // security-test paths working), user data directory in packaged mode so a
    // read-only install directory is never written to.
    let state_dir = layout.state_dir.clone();
    let log_dir = layout.log_dir.clone();
    std::fs::create_dir_all(&state_dir)
        .map_err(|e| format!("Cannot create {}: {}", state_dir.display(), e))?;
    let port_file = state_dir.join("backend.port");
    let _ = std::fs::remove_file(&port_file);

    reporter.stage(status::Stage::PreparingPlaywright);
    let browsers = layout.browsers_dir.clone();

    // Everything spawned from here on is cleaned up automatically on exit.
    let mut supervisor = Supervisor::new()?;

    reporter.stage(status::Stage::StartingBackend);
    println!("Starting backend on an OS-assigned loopback port ...");
    let backend_idx = supervisor.start(
        "backend",
        &mut backend_command(&layout.backend_dir, &python, &storage, &browsers, &port_file, session.internal_token()),
        &log_dir,
    )?;
    let backend_port = ports::read_port_file(
        &port_file,
        &mut supervisor.services[backend_idx].child,
        Duration::from_secs(60),
    )?;
    let backend_addr = SocketAddr::from((ports::LOOPBACK, backend_port));
    ok(&format!("Backend internal port: {}", backend_port));

    let backend_log = supervisor.services[backend_idx].log_path.clone();
    let elapsed = probe::wait_ready_with_headers(
        "backend",
        &mut supervisor.services[backend_idx].child,
        backend_addr,
        "/api/health",
        |code| code == 200,
        Duration::from_secs(180),
        Duration::from_secs(3),
        &backend_log,
        &session.internal_header_line(),
    )?;
    ok(&format!("Backend is healthy after {:.1}s", elapsed.as_secs_f64()));

    let (frontend_timeout, read_timeout) = match mode {
        FrontendMode::Standalone => (Duration::from_secs(120), Duration::from_secs(5)),
        // The dev server compiles routes on the first request, so allow more time.
        FrontendMode::Development => (Duration::from_secs(300), Duration::from_secs(30)),
    };

    reporter.stage(status::Stage::StartingFrontend);
    let mut frontend_idx = 0usize;
    let mut frontend_port = 0u16;
    let mut last_error = String::new();
    for attempt in 1..=FRONTEND_ATTEMPTS {
        let port = ports::reserve_loopback()?;
        println!("Starting frontend on 127.0.0.1:{} (attempt {}) ...", port, attempt);
        let idx = supervisor.start(
            "frontend",
            &mut frontend_command(&layout, &node, mode, port, backend_port),
            &log_dir,
        )?;
        let log = supervisor.services[idx].log_path.clone();
        let addr = SocketAddr::from((ports::LOOPBACK, port));
        match probe::wait_ready(
            "frontend",
            &mut supervisor.services[idx].child,
            addr,
            "/",
            |code| (200..500).contains(&code),
            frontend_timeout,
            read_timeout,
            &log,
        ) {
            Ok(elapsed) => {
                frontend_idx = idx;
                frontend_port = port;
                ok(&format!("Frontend is ready after {:.1}s", elapsed.as_secs_f64()));
                break;
            }
            Err(message) => {
                supervisor.discard(idx);
                println!("[WARN] frontend attempt {} failed: {}", attempt, message);
                last_error = message;
            }
        }
    }
    if frontend_port == 0 {
        return Err(last_error);
    }
    let frontend_addr = SocketAddr::from((ports::LOOPBACK, frontend_port));
    ok(&format!("Frontend internal port: {}", frontend_port));
    // Symmetric diagnostics: the security tests need both internal ports.
    let _ = std::fs::write(state_dir.join("frontend.port"), frontend_port.to_string());

    let proxy = proxy::Proxy::start(
        public_listener,
        proxy::Routes {
            backend: backend_addr,
            frontend: frontend_addr,
        },
        session.clone(),
    );
    ok("Reverse proxy is listening on the public origin");

    // The public path is the real data path, so a failure here is fatal.
    // The launcher has no browser cookie, so it presents the session cookie.
    reporter.stage(status::Stage::CheckingServices);
    let frontend_log = supervisor.services[frontend_idx].log_path.clone();
    if let Err(message) = proxy::verify_public_routes(public_addr, &session.cookie_header()) {
        return Err(format!("{}. See log: {}", message, frontend_log.display()));
    }
    ok("Public / and /api/health verified through the proxy with the session cookie");

    // The browser gets the one-time bootstrap URL; the console shows only the
    // clean origin so no secret reaches the terminal or a log file.
    reporter.stage(status::Stage::OpeningBrowser);
    if matches!(std::env::var("PELDRUN_NO_BROWSER").as_deref(), Ok("1")) {
        ok("Browser launch skipped (PELDRUN_NO_BROWSER=1)");
    } else {
        match open_browser(&session.bootstrap_url()) {
            Ok(()) => ok(&format!("Opened default browser at {}", app_url)),
            Err(message) => println!("[WARN] {}", message),
        }
    }

    reporter.running();
    println!();
    println!("PELDRUN is running at {}", app_url);
    println!("Press Enter here to stop all services and exit.");

    // Watch for Enter or Ctrl+C on background threads while monitoring children.
    let (tx, rx) = mpsc::channel();
    let tx_ctrlc = tx.clone();
    ctrlc::set_handler(move || {
        let _ = tx_ctrlc.send(());
    })
    .map_err(|e| format!("Failed to set Ctrl-C handler: {}", e))?;

    thread::spawn(move || {
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        let _ = tx.send(());
    });

    loop {
        if rx.recv_timeout(Duration::from_millis(200)).is_ok() {
            break;
        }
        for service in supervisor.services.iter_mut() {
            if let Some(exit) = service.child.try_wait().map_err(|e| e.to_string())? {
                proxy.stop();
                return Err(format!(
                    "{} stopped unexpectedly ({}). See log: {}",
                    service.name,
                    exit,
                    service.log_path.display()
                ));
            }
        }
    }

    // Stop accepting new connections before tearing the services down.
    proxy.stop();
    Ok(())
}

fn main() {
    let reporter = std::sync::Arc::new(status::Reporter::new());
    let splash = ui::splash::start(reporter.clone());
    let result = run(reporter.clone());
    match &result {
        Ok(()) => reporter.stopped(),
        Err(message) => reporter.error(message),
    }
    // Wait for the splash to close (and any error dialog to be acknowledged)
    // before exiting, so a failure is always visible to the user.
    splash.finish();
    match result {
        Ok(()) => {
            ok("All services stopped. No orphan processes should remain.");
        }
        Err(message) => {
            eprintln!("[FAIL] {}", message);
            std::process::exit(1);
        }
    }
}
