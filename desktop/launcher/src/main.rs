// desktop/launcher/src/main.rs
// PELDRUN Launcher - Milestone 4 (decision D1, Option C + single-instance handoff).

// Hide the console window in release builds. The splash and tray provide all
// user-facing feedback; stdout/stderr remain available in debug builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod activate;
mod job;
mod logger;
mod migrate;
mod paths;
mod ports;
mod probe;
mod proxy;
mod runtime;
mod security;
mod services;
mod settings;
mod setup;
mod single_instance;
mod status;
#[cfg_attr(windows, path = "tray.rs")]
#[cfg_attr(not(windows), path = "tray_unix.rs")]
mod tray;
#[cfg(not(windows))]
mod splash_unix;
mod ui;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use services::{spawn_service, stop_all, Service};

const PUBLIC_PORT: u16 = 13088;
const FRONTEND_ATTEMPTS: usize = 3;
const RESTART_MAX_ATTEMPTS: u32 = 3;
const RESTART_BASE_DELAY: Duration = Duration::from_secs(2);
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

// desktop/launcher/src/main.rs
     fn discard(&mut self, index: usize) {
         if index < self.services.len() {
             let mut service = self.services.remove(index);
             stop_all(std::slice::from_mut(&mut service));
         }
     }

     fn restart(
         &mut self,
         index: usize,
         command: &mut Command,
         log_dir: &Path,
     ) -> Result<(), String> {
         if index >= self.services.len() {
             return Err("Invalid service index for restart".to_string());
         }

         let name = self.services[index].name;
         let mut old_service = self.services.remove(index);
         stop_all(std::slice::from_mut(&mut old_service));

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

         ok(&format!("{} restarted (pid {})", name, service.child.id()));
         self.services.insert(index, service);
         Ok(())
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
    if cfg!(target_os = "macos") {
        // Orphan guard: macOS has no PDEATHSIG. If the launcher is force-killed,
        // this process is reparented and os.getppid() changes; exit instead of
        // lingering as a stray backend (plan 1.2).
        lines.push("import threading, time".to_string());
        lines.push("_PELDRUN_PPID = os.getppid()".to_string());
        lines.push("def _orphan_watch():".to_string());
        lines.push("    while True:".to_string());
        lines.push("        if os.getppid() != _PELDRUN_PPID:".to_string());
        lines.push("            os._exit(0)".to_string());
        lines.push("        time.sleep(1)".to_string());
        lines.push("threading.Thread(target=_orphan_watch, daemon=True).start()".to_string());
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
    lines.push("        if scope['type'] == 'http' and scope.get('path') == '/__peldrun_shutdown':".to_string());
    lines.push("            srv = _ctl.get('server')".to_string());
    lines.push("            if srv is not None:".to_string());
    lines.push("                srv.should_exit = True".to_string());
    lines.push("            body = b'{\"ok\":true}'".to_string());
    lines.push("            await send({'type': 'http.response.start', 'status': 200, 'headers': [(b'content-type', b'application/json'), (b'content-length', str(len(body)).encode('ascii'))]})".to_string());
    lines.push("            await send({'type': 'http.response.body', 'body': body})".to_string());
    lines.push("            return".to_string());
    lines.push("        await self.app(scope, receive, send)".to_string());
    lines.push("_ctl = {}".to_string());
    lines.push("config = uvicorn.Config(_Guard(_app), log_level='info', interface='asgi3')".to_string());
    lines.push("_server = uvicorn.Server(config)".to_string());
    lines.push("_ctl['server'] = _server".to_string());
    lines.push("_server.run(sockets=[sock])".to_string());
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
    #[cfg(target_os = "macos")]
    {
        // Orphan guard: macOS has no PDEATHSIG. Preload a tiny watchdog that
        // exits when this process is reparented after a force-killed launcher.
        // process.ppid is a live getter in Node, so polling detects the change.
        let guard = layout.state_dir.join("frontend-orphan-guard.cjs");
        const GUARD_JS: &str = concat!(
            "// Generated by the PELDRUN launcher. Do not edit.\n",
            "const expected = process.ppid;\n",
            "const timer = setInterval(() => {\n",
            "  if (process.ppid !== expected) process.exit(0);\n",
            "}, 1000);\n",
            "timer.unref();\n",
        );
        if std::fs::write(&guard, GUARD_JS).is_ok() {
            cmd.arg("--require").arg(&guard);
        }
    }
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

// One-shot maintenance commands (user-selectable storage root). These run
// before the single-instance guard: they only touch the settings file, never
// the running services. Changes apply on the next launch.
fn handle_cli_commands(user_data: &Path) -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(first) = args.first() else {
        return Ok(());
    };
    match first.as_str() {
        "--set-storage-root" => {
            let value = args
                .get(1)
                .ok_or_else(|| "--set-storage-root requires a directory path argument.".to_string())?;
            let candidate = PathBuf::from(value.trim());
            // Only guard against the install tree in packaged mode; inside a
            // development checkout, placing data in the repo is normal.
            let install_root = paths::Layout::discover(user_data)
                .ok()
                .filter(|layout| layout.mode == paths::AppMode::Packaged)
                .map(|layout| layout.root);
            let warnings = settings::validate_storage_candidate(&candidate, install_root.as_deref())?;
            let mut current = settings::Settings::load(user_data).unwrap_or_default();
            current.storage_root = Some(candidate.clone());
            current.save(user_data)?;
            ok(&format!("Storage root saved: {}", candidate.display()));
            for message in warnings {
                warn(&message);
            }
            warn("Existing data is not moved by this command. Use --move-storage-root <dir> to relocate it with SHA-256 verification.");
            ok("The new location takes effect the next time PELDRUN starts.");
            std::process::exit(0);
        }
        "--move-storage-root" => {
            let value = args
                .get(1)
                .ok_or_else(|| "--move-storage-root requires a destination directory argument.".to_string())?;
            let dest = PathBuf::from(value.trim());
            // Relocation must not race live databases: refuse while running.
            let _guard = match single_instance::acquire(user_data) {
                Ok(Some(guard)) => guard,
                Ok(None) => {
                    return Err("PELDRUN is running. Stop it (tray Exit or Enter in its console) before moving storage.".to_string());
                }
                Err(message) => return Err(message),
            };
            if std::env::var("PELDRUN_STORAGE_ROOT").is_ok_and(|v| !v.trim().is_empty()) {
                warn("PELDRUN_STORAGE_ROOT is set; it will keep overriding the saved location at boot.");
            }
            let current = settings::Settings::load(user_data).unwrap_or_default();
            let (source, _source_kind) = settings::resolve_storage_root(user_data, &current)?;
            let install_root = paths::Layout::discover(user_data)
                .ok()
                .filter(|layout| layout.mode == paths::AppMode::Packaged)
                .map(|layout| layout.root);
            let report = migrate::move_storage(&source, &dest, install_root.as_deref())?;
            let mut updated = current;
            updated.storage_root = Some(dest.clone());
            updated.save(user_data)?;
            ok(&format!(
                "Moved {} files ({:.1} MiB) with SHA-256 verification.",
                report.files,
                report.bytes as f64 / (1024.0 * 1024.0)
            ));
            ok(&format!("Storage root is now {} (saved setting).", dest.display()));
            warn(&format!(
                "The old data remains at {} . After confirming the app works, you may delete it manually.",
                source.display()
            ));
            std::process::exit(0);
        }
        "--show-settings" => {
            let current = settings::Settings::load(user_data).unwrap_or_default();
            ok(&format!("Settings file: {}", settings::settings_path(user_data).display()));
            let (storage, source) = settings::resolve_storage_root(user_data, &current)?;
            ok(&format!("Storage root: {} ({})", storage.display(), source.label()));
            let (config, source) = settings::resolve_config_dir(user_data, &current)?;
            ok(&format!("Config dir: {} ({})", config.display(), source.label()));
            std::process::exit(0);
        }
        other => {
            // Ignore unknown arguments (desktop environments may inject some,
            // e.g. macOS process serial numbers) but leave a diagnostic trail.
            warn(&format!("Ignoring unknown argument: {}", other));
        }
    }
    Ok(())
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

    let mut launcher_settings = match settings::Settings::load(&user_data) {
        Ok(s) => s,
        Err(message) => {
            warn(&format!("{} Falling back to default locations.", message));
            settings::Settings::default()
        }
    };
    let default_storage = user_data.join("peldrun-home").join("storage");
    let local = std::sync::Arc::new(setup::LocalContext {
        reporter: reporter.clone(),
        user_data: user_data.clone(),
        info: setup::build_info(&user_data, &default_storage, &layout, &rt.node_version),
    });
    if setup::needs_setup(&user_data, &launcher_settings) {
        ok("First run detected: opening the setup wizard in your browser.");
        // Hide the native splash while the browser wizard is on screen so it
        // cannot cover the folder choice (plan 2). Cleared on every outcome.
        reporter.set_setup_active(true);
        let outcome = setup::run_setup(&public_listener, session.clone(), local.clone(), &layout);
        reporter.set_setup_active(false);
        match outcome? {
            setup::SetupOutcome::Completed => {
                launcher_settings = settings::Settings::load(&user_data).unwrap_or_default();
                ok("Setup completed; continuing startup.");
            }
            setup::SetupOutcome::Exit => {
                ok("Setup cancelled by the user; exiting.");
                return Ok(());
            }
        }
    }
    let (storage, storage_source) = settings::resolve_storage_root(&user_data, &launcher_settings)?;
    if storage_source != settings::PathSource::SettingsFile {
        std::fs::create_dir_all(&storage)
            .map_err(|e| format!("Cannot create storage dir {}: {}", storage.display(), e))?;
    }
    ok(&format!("Storage root: {} ({})", storage.display(), storage_source.label()));
    let (config_dir, config_source) = settings::resolve_config_dir(&user_data, &launcher_settings)?;
    if config_source != settings::PathSource::SettingsFile {
        std::fs::create_dir_all(&config_dir)
            .map_err(|e| format!("Cannot create config dir {}: {}", config_dir.display(), e))?;
    }
    ok(&format!("Config dir: {} ({})", config_dir.display(), config_source.label()));

    let state_dir = layout.state_dir.clone();
    let log_dir = layout.log_dir.clone();
    std::fs::create_dir_all(&state_dir)
        .map_err(|e| format!("Cannot create {}: {}", state_dir.display(), e))?;
    let port_file = state_dir.join("backend.port");
    let _ = std::fs::remove_file(&port_file);

    reporter.stage(status::Stage::PreparingPlaywright);
    let browsers = layout.browsers_dir.clone();

    // Start the proxy BEFORE the upstream services exist. In boot mode it
    // serves a local progress page on every platform (Linux/macOS have no
    // native splash), then routes to the real services once published.
    let boot = std::sync::Arc::new(proxy::BootControl::new());
    let proxy = proxy::Proxy::start(public_listener, boot.clone(), session.clone(), local.clone());
    ok("Reverse proxy is listening on the public origin (startup progress mode)");
    // Windows has a working native splash (ui/splash.rs) that already renders
    // the boot stages, so the browser opens only when the app is ready.
    // Linux/macOS have no working native splash (D8), so the browser opens
    // early on the local progress page - their only startup feedback.
    if !cfg!(windows)
        && !matches!(std::env::var("PELDRUN_NO_BROWSER").as_deref(), Ok("1"))
        && !session.ticket_consumed()
    {
        match open_browser(&session.bootstrap_url()) {
            Ok(()) => ok(&format!("Opened default browser at {} (startup progress)", app_url)),
            Err(message) => warn(&message),
        }
    }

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
    let mut backend_addr = SocketAddr::from((ports::LOOPBACK, backend_port));
    ok(&format!("Backend internal port: {}", backend_port));
    // Enable graceful backend shutdown via its launcher-only control path.
    // The frontend has no control endpoint and is stopped by signal/force.
    supervisor.services[backend_idx].control = Some(services::ControlEndpoint {
        addr: backend_addr,
        token: session.internal_token().to_string(),
    });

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
    let mut frontend_addr = SocketAddr::from((ports::LOOPBACK, frontend_port));
    ok(&format!("Frontend internal port: {}", frontend_port));
    let _ = std::fs::write(state_dir.join("frontend.port"), frontend_port.to_string());

    boot.publish(proxy::Routes {
        backend: backend_addr,
        frontend: frontend_addr,
    });
    ok("Upstream services published to the proxy");

    reporter.stage(status::Stage::CheckingServices);
    let frontend_log = supervisor.services[frontend_idx].log_path.clone();
    if let Err(message) = proxy::verify_public_routes(public_addr, &session.cookie_header()) {
        return Err(format!("{}. See log: {}", message, frontend_log.display()));
    }
    ok("Public / and /api/health verified through the proxy with the session cookie");

    reporter.stage(status::Stage::OpeningBrowser);
    if matches!(std::env::var("PELDRUN_NO_BROWSER").as_deref(), Ok("1")) {
        ok("Browser launch skipped (PELDRUN_NO_BROWSER=1)");
    } else if cfg!(windows) && !session.ticket_consumed() {
        // Windows: the native splash covered the boot and no wizard tab is
        // open. Open the app now via the fresh one-time ticket.
        match open_browser(&session.bootstrap_url()) {
            Ok(()) => ok(&format!("Opened default browser at {}", app_url)),
            Err(message) => warn(&message),
        }
    } else {
        // A browser tab is already open (Unix early progress, or the setup
        // wizard on any platform). It switches to the app once phase==running.
        ok("Browser will switch from startup progress to the app automatically.");
    }

    reporter.running();

    // Start the system tray icon (Phase 4)
    let started_at = Instant::now();
    let mut tray_handle = {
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

    // Stdin shutdown reader. A deliberate line (Enter in a terminal, or a
    // newline written through a pipe by a test harness) requests shutdown.
    // EOF and read errors are ignored on purpose: Windows release builds have
    // no console and the smoke harness points stdin at a null device, where
    // read_line returns Ok(0) immediately and must NOT stop the app. The
    // channel stays usable regardless because the Ctrl-C handler holds its
    // own sender (`tx_ctrlc`) and the tray has a separate command path.
    thread::spawn(move || {
        let mut line = String::new();
        match std::io::stdin().read_line(&mut line) {
            Ok(0) | Err(_) => {}
            Ok(_) => {
                let _ = tx.send(());
            }
        }
    });

    loop {
        // Check for tray commands (non-blocking)
        if let Some(cmd) = tray_handle.try_recv() {
            match cmd {
                tray::TrayCommand::OpenBrowser => {
                    // Use the bootstrap path (not the bare URL) so a browser
                    // whose cookies were cleared can log in again live.
                    match session.issue_bootstrap_url() {
                        Ok(url) => match open_browser(&url) {
                            Ok(()) => ok("Opened browser from tray menu"),
                            Err(e) => warn(&e),
                        },
                        Err(e) => warn(&format!("Cannot issue login ticket: {}", e)),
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

        // Monitor child processes. A crashed service is restarted with backoff
        // (3 attempts: 2s/4s/8s); routes are re-published after each recovery.
        // Exhausting the attempts is fatal. Shutdown requests stay responsive
        // between attempts.
        for index in 0..supervisor.services.len() {
            let exit = match supervisor.services[index].child.try_wait() {
                Ok(Some(exit)) => exit,
                Ok(None) => continue,
                Err(e) => return Err(e.to_string()),
            };
            let name = supervisor.services[index].name;
            warn(&format!(
                "{} stopped unexpectedly ({}). See log: {}",
                name,
                exit,
                supervisor.services[index].log_path.display()
            ));

            let mut recovered = false;
            for attempt in 1..=RESTART_MAX_ATTEMPTS {
                if rx.try_recv().is_ok()
                    || matches!(tray_handle.try_recv(), Some(tray::TrayCommand::Exit))
                {
                    proxy.stop();
                    return Ok(());
                }
                let delay = RESTART_BASE_DELAY * 2u32.pow(attempt - 1);
                warn(&format!(
                    "Restarting {} (attempt {}/{}) in {}s ...",
                    name,
                    attempt,
                    RESTART_MAX_ATTEMPTS,
                    delay.as_secs()
                ));
                thread::sleep(delay);

                let result = (|| -> Result<(), String> {
                    if index == backend_idx {
                        let _ = std::fs::remove_file(&port_file);
                        supervisor.restart(
                            index,
                            &mut backend_command(
                                &layout.backend_dir,
                                &python,
                                &storage,
                                &config_dir,
                                &browsers,
                                &port_file,
                                session.internal_token(),
                            ),
                            &log_dir,
                        )?;
                        let port = ports::read_port_file(
                            &port_file,
                            &mut supervisor.services[index].child,
                            Duration::from_secs(60),
                        )?;
                        backend_addr = SocketAddr::from((ports::LOOPBACK, port));
                        supervisor.services[index].control = Some(services::ControlEndpoint {
                            addr: backend_addr,
                            token: session.internal_token().to_string(),
                        });
                        let log = supervisor.services[index].log_path.clone();
                        probe::wait_ready_with_headers(
                            "backend",
                            &mut supervisor.services[index].child,
                            backend_addr,
                            "/api/health",
                            |code| code == 200,
                            Duration::from_secs(180),
                            Duration::from_secs(3),
                            &log,
                            &session.internal_header_line(),
                        )?;
                    } else {
                        let port = ports::reserve_loopback()?;
                        supervisor.restart(
                            index,
                            &mut frontend_command(&layout, &node, mode, port, backend_addr.port()),
                            &log_dir,
                        )?;
                        frontend_addr = SocketAddr::from((ports::LOOPBACK, port));
                        let log = supervisor.services[index].log_path.clone();
                        probe::wait_ready(
                            "frontend",
                            &mut supervisor.services[index].child,
                            frontend_addr,
                            "/",
                            |code| (200..500).contains(&code),
                            Duration::from_secs(120),
                            Duration::from_secs(5),
                            &log,
                        )?;
                        let _ = std::fs::write(state_dir.join("frontend.port"), port.to_string());
                    }
                    Ok(())
                })();

                match result {
                    Ok(()) => {
                        boot.publish(proxy::Routes {
                            backend: backend_addr,
                            frontend: frontend_addr,
                        });
                        ok(&format!("{} recovered; routes re-published", name));
                        recovered = true;
                        break;
                    }
                    Err(message) => {
                        warn(&format!("{} restart attempt {} failed: {}", name, attempt, message));
                    }
                }
            }
            if !recovered {
                proxy.stop();
                return Err(format!(
                    "{} could not be restarted after {} attempts. See log: {}",
                    name,
                    RESTART_MAX_ATTEMPTS,
                    supervisor.services[index].log_path.display()
                ));
            }
        }
    }

    // Remove the tray icon before services stop so it never outlives the
    // process. Early-return paths rely on TrayHandle::Drop instead.
    tray_handle.close();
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

    // One-shot maintenance commands. These run before the single-instance
    // guard so they work while the app is running; changes apply next launch.
    if let Err(message) = handle_cli_commands(&user_data) {
        fail(&message);
        std::process::exit(1);
    }

    let _instance_guard = match single_instance::acquire(&user_data) {
        Ok(Some(guard)) => guard,
        Ok(None) => handoff_or_take_over(&user_data),
        Err(message) => {
            eprintln!("[FAIL] {}", message);
            std::process::exit(1);
        }
    };

    #[cfg(not(target_os = "macos"))]
    {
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

    // macOS: Cocoa requires the event loop on the main thread (plan 1.1).
    // The supervisor runs on a worker; the main thread owns the tray and
    // forwards Open/Exit through a channel. The loop exits only after the
    // supervisor finished, so shutdown stays clean (no orphan processes).
    #[cfg(target_os = "macos")]
    {
        let reporter = std::sync::Arc::new(status::Reporter::new());
        let splash = crate::splash_unix::start(reporter.clone());
        let (cmd_tx, cmd_rx) = mpsc::channel::<tray::TrayCommand>();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        tray::set_macos_tray_rx(cmd_rx);
        let worker_reporter = reporter.clone();
        let worker = thread::Builder::new()
            .name("peldrun-supervisor".into())
            .spawn(move || {
                let result = run(worker_reporter, user_data);
                let _ = done_tx.send(());
                result
            });
        let worker = match worker {
            Ok(w) => w,
            Err(message) => {
                fail(&format!("Cannot spawn supervisor thread: {}", message));
                std::process::exit(1);
            }
        };
        tray::run_macos_event_loop(cmd_tx, done_rx);
        let result = worker
            .join()
            .unwrap_or_else(|_| Err("supervisor thread panicked".to_string()));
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
}
