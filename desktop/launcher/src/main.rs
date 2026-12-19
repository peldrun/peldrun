// desktop/launcher/src/main.rs
// PELDRUN Launcher - Milestone 4 (decision D1, Option C + single-instance handoff).

// Hide the console window in release builds. The splash and tray provide all
// user-facing feedback; stdout/stderr remain available in debug builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod activate;
mod job;
mod logger;
mod paths;
mod ports;
mod probe;
mod proxy;
mod runtime;
mod security;
mod services;
mod single_instance;
mod status;
#[cfg_attr(windows, path = "tray.rs")]
#[cfg_attr(not(windows), path = "tray_unix.rs")]
mod tray;
#[cfg(not(windows))]
mod splash_unix;
mod ui;

use std::io::IsTerminal;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use services::{spawn_service, stop_all, Service};

const PUBLIC_PORT: u16 = 13088;
const FRONTEND_ATTEMPTS: usize = 3;
const HANDOFF_DEADLINE: Duration = Duration::from_secs(120);
const HANDOFF_POLL: Duration = Duration::from_millis(500);

#[derive(Clone, Copy)]
enum FrontendMode {
    Standalone,
    Development,
}

fn ok(msg: &str) {
    println!("[OK]   {}", msg);
    crate::logger::info(msg);
}

fn warn(msg: &str) {
    println!("[WARN] {}", msg);
    crate::logger::warn(msg);
}

fn fail(msg: &str) {
    eprintln!("[FAIL] {}", msg);
    crate::logger::error(msg);
}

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
            if !matches!(std::env::var("PELDRUN_ALLOW_UNCONTAINED").as_deref(), Ok("1")) {
                stop_all(std::slice::from_mut(&mut service));
                return Err(format!(
                    "{} could not be contained by the launcher job: {}. Set PELDRUN_ALLOW_UNCONTAINED=1 to run uncontained (development only).",
                    name, message
                ));
            }
            warn(&format!(
                "{} is not contained by the launcher job: {} (PELDRUN_ALLOW_UNCONTAINED=1)",
                name, message
            ));
        }
        ok(&format!("{} started (pid {})", name, service.child.id()));
        self.services.push(service);
        Ok(self.services.len() - 1)
    }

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

fn resolve_storage_root() -> Result<PathBuf, String> {
    if let Ok(value) = std::env::var("PELDRUN_STORAGE_ROOT") {
        if !value.trim().is_empty() {
            return Ok(PathBuf::from(value.trim()));
        }
    }
    Ok(user_data_dir()?.join("peldrun-home").join("storage"))
}

fn resolve_config_dir() -> Result<PathBuf, String> {
    if let Ok(value) = std::env::var("PELDRUN_CONFIG_DIR") {
        if !value.trim().is_empty() {
            return Ok(PathBuf::from(value.trim()));
        }
    }
    Ok(user_data_dir()?.join("peldrun-home").join("config"))
}

fn resolve_config_dir() -> Result<PathBuf, String> {
    if let Ok(value) = std::env::var("PELDRUN_CONFIG_DIR") {
        if !value.trim().is_empty() {
            return Ok(PathBuf::from(value.trim()));
        }
    }
    Ok(user_data_dir()?.join("peldrun-home").join("config"))
}

fn backend_command(
    backend_dir: &Path,
    python: &Path,
    storage: &Path,
    config: &Path,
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
        .env_remove("PYTHONPATH")
        .env_remove("PYTHONHOME")
        .env_remove("VIRTUAL_ENV")
        .env("PYTHONNOUSERSITE", "1")
        .env("PYTHONUTF8", "1")
        .env("PYTHONUNBUFFERED", "1")
        .env("PELDRUN_STORAGE_ROOT", storage)
        .env("PELDRUN_CONFIG_DIR", config)
        .env("PLAYWRIGHT_BROWSERS_PATH", browsers)
        .env("PELDRUN_PORT_FILE", port_file)
        .env("PELDRUN_INTERNAL_TOKEN", internal_token)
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

const BROWSER_HINT: &str =
    "Could not open the default browser automatically. Open the PELDRUN address shown above manually.";

#[cfg(windows)]
pub(crate) fn open_browser(url: &str) -> Result<(), String> {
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
    if result as isize > 32 {
        Ok(())
    } else {
        Err(BROWSER_HINT.to_string())
    }
}

#[cfg(not(windows))]
pub(crate) fn open_browser(url: &str) -> Result<(), String> {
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

fn handoff_or_take_over(user_data: &Path) -> single_instance::InstanceGuard {
    let deadline = Instant::now() + HANDOFF_DEADLINE;
    loop {
        match activate::try_activate(user_data) {
            activate::Activation::Success => {
                ok("PELDRUN is already running; opened the browser on the active session.");
                std::process::exit(0);
            }
            activate::Activation::Booting => {
                ok("PELDRUN is already starting up; it will open in your browser when ready.");
                std::process::exit(0);
            }
            activate::Activation::Failed(message) => {
                fail(&format!("Handoff to the running PELDRUN failed: {}", message));
                std::process::exit(1);
            }
            activate::Activation::NoInstance => {
                match single_instance::acquire(user_data) {
                    Ok(Some(guard)) => {
                        warn("The previous PELDRUN instance is gone; taking over as the primary instance.");
                        return guard;
                    }
                    Ok(None) => {}
                    Err(message) => {
                        fail(&message);
                        std::process::exit(1);
                    }
                }
                if Instant::now() >= deadline {
                    fail("The running PELDRUN instance did not accept the handoff in time. Stop it from its console window, then start again.");
                    std::process::exit(1);
                }
                thread::sleep(HANDOFF_POLL);
            }
        }
    }
}

fn run(reporter: std::sync::Arc<status::Reporter>, user_data: PathBuf) -> Result<(), String> {
    println!("PELDRUN Launcher - milestone 4 (public origin + reverse proxy + handoff)");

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

    let public_listener = ports::bind_public(PUBLIC_PORT)?;
    let public_addr = SocketAddr::from((ports::LOOPBACK, PUBLIC_PORT));
    let app_url = format!("http://127.0.0.1:{}", PUBLIC_PORT);
    ok(&format!("Public origin reserved: {}", app_url));

    let session = std::sync::Arc::new(security::Session::new(PUBLIC_PORT)?);
    ok("Local session token generated (value is never logged)");

    let _ipc_server = activate::start_server(&user_data, session.clone(), reporter.clone())
        .map_err(|e| format!("Cannot start the activation server: {}", e))?;
    ok("Single-instance handoff channel is listening (loopback only)");

    if let Ok(path) = std::env::var("PELDRUN_TEST_SECRETS_FILE") {
        if !path.trim().is_empty() {
            let payload = serde_json::json!({
                "cookie_header": session.cookie_header(),
                "bootstrap_url": session.bootstrap_url(),
            });
            std::fs::write(path.trim(), payload.to_string())
                .map_err(|e| format!("Cannot write test secrets file: {}", e))?;
            warn(&format!(
                "PELDRUN_TEST_SECRETS_FILE is set: session secrets written to {} (test mode only).",
                path.trim()
            ));
        }
    }

    let storage = resolve_storage_root()?;
    std::fs::create_dir_all(&storage)
        .map_err(|e| format!("Cannot create storage dir {}: {}", storage.display(), e))?;
    ok(&format!("Storage root: {}", storage.display()));
    let config_dir = resolve_config_dir()?;
    std::fs::create_dir_all(&config_dir)
        .map_err(|e| format!("Cannot create config dir {}: {}", config_dir.display(), e))?;
    ok(&format!("Config dir: {}", config_dir.display()));

    let state_dir = layout.state_dir.clone();
    let log_dir = layout.log_dir.clone();
    std::fs::create_dir_all(&state_dir)
        .map_err(|e| format!("Cannot create {}: {}", state_dir.display(), e))?;
    let port_file = state_dir.join("backend.port");
    let _ = std::fs::remove_file(&port_file);

    reporter.stage(status::Stage::PreparingPlaywright);
    let browsers = layout.browsers_dir.clone();

    let mut supervisor = Supervisor::new()?;

    reporter.stage(status::Stage::StartingBackend);
    println!("Starting backend on an OS-assigned loopback port ...");
    let backend_idx = supervisor.start(
        "backend",
        &mut backend_command(&layout.backend_dir, &python, &storage, &config_dir, &browsers, &port_file, session.internal_token()),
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
                warn(&format!("frontend attempt {} failed: {}", attempt, message));
                last_error = message;
            }
        }
    }
    if frontend_port == 0 {
        return Err(last_error);
    }
    let frontend_addr = SocketAddr::from((ports::LOOPBACK, frontend_port));
    ok(&format!("Frontend internal port: {}", frontend_port));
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

    reporter.stage(status::Stage::CheckingServices);
    let frontend_log = supervisor.services[frontend_idx].log_path.clone();
    if let Err(message) = proxy::verify_public_routes(public_addr, &session.cookie_header()) {
        return Err(format!("{}. See log: {}", message, frontend_log.display()));
    }
    ok("Public / and /api/health verified through the proxy with the session cookie");

    reporter.stage(status::Stage::OpeningBrowser);
    if matches!(std::env::var("PELDRUN_NO_BROWSER").as_deref(), Ok("1")) {
        ok("Browser launch skipped (PELDRUN_NO_BROWSER=1)");
    } else {
        match open_browser(&session.bootstrap_url()) {
            Ok(()) => ok(&format!("Opened default browser at {}", app_url)),
            Err(message) => warn(&message),
        }
    }

    reporter.running();

    // Start the system tray icon (Phase 4)
    let started_at = Instant::now();
    let tray_handle = {
        #[cfg(windows)]
        { tray::start_tray(reporter.clone(), started_at, backend_port, frontend_port) }
        #[cfg(not(windows))]
        { tray::start_tray(reporter.clone(), started_at, backend_port, frontend_port) }
    }
    .map_err(|e| format!("Cannot start system tray: {}", e))?;
    ok("System tray icon is active (right-click for menu)");

    println!();
    println!("PELDRUN is running at {}", app_url);
    println!("System tray icon is active. Right-click for menu (Open, Status, Exit).");
    println!("Press Enter here to stop all services and exit.");

    let (tx, rx) = mpsc::channel();
    let tx_ctrlc = tx.clone();
    ctrlc::set_handler(move || {
        let _ = tx_ctrlc.send(());
    })
    .map_err(|e| format!("Failed to set Ctrl-C handler: {}", e))?;

    // On Windows release builds the launcher runs with no console, so stdin
    // is invalid and read_line would return Ok(0) immediately, signalling a
    // shutdown. Only install the reader when a real terminal is attached.
    if std::io::stdin().is_terminal() {
        thread::spawn(move || {
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            let _ = tx.send(());
        });
    } else {
        // `tx` is intentionally dropped here. The shutdown channel remains
        // open via the `tx_ctrlc` clone held by the Ctrl-C handler, so
        // `rx.recv_timeout` continues to block until either Ctrl-C fires or
        // the tray sends Exit.
        drop(tx);
    }

    loop {
        // Check for tray commands (non-blocking)
        if let Some(cmd) = tray_handle.try_recv() {
            match cmd {
                tray::TrayCommand::OpenBrowser => {
                    match open_browser(&format!("http://127.0.0.1:{}", PUBLIC_PORT)) {
                        Ok(()) => ok("Opened browser from tray menu"),
                        Err(e) => warn(&e),
                    }
                }
                tray::TrayCommand::Exit => {
                    println!("[INFO] Exit requested from system tray");
                    break;
                }
            }
        }

        // Check for Enter key or Ctrl+C
        if rx.recv_timeout(Duration::from_millis(200)).is_ok() {
            break;
        }

        // Monitor child processes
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

    proxy.stop();
    Ok(())
}

fn main() {
    let user_data = match user_data_dir() {
        Ok(dir) => dir,
        Err(message) => {
            eprintln!("[FAIL] {}", message);
            std::process::exit(1);
        }
    };

    // Initialize the log file right after we know where user data lives.
    // Failures here are non-fatal: logging is a diagnostic aid, not a
    // functional requirement.
    if let Err(message) = logger::init(&user_data) {
        eprintln!("[WARN] Launcher log could not be initialized: {}", message);
    }

    let _instance_guard = match single_instance::acquire(&user_data) {
        Ok(Some(guard)) => guard,
        Ok(None) => handoff_or_take_over(&user_data),
        Err(message) => {
            eprintln!("[FAIL] {}", message);
            std::process::exit(1);
        }
    };

    let reporter = std::sync::Arc::new(status::Reporter::new());
    #[cfg(windows)]
    let splash = ui::splash::start(reporter.clone());
    #[cfg(not(windows))]
    let splash = crate::splash_unix::start(reporter.clone());
    let result = run(reporter.clone(), user_data);
    match &result {
        Ok(()) => reporter.stopped(),
        Err(message) => reporter.error(message),
    }
    splash.finish();
    match result {
        Ok(()) => {
            ok("All services stopped. No orphan processes should remain.");
            ok("Single-instance handoff channel closed; IPC file removed.");
        }
        Err(message) => {
            fail(&message);
            std::process::exit(1);
        }
    }
}
