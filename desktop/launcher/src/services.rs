// desktop/launcher/src/services.rs
// Child process supervision: per-service logs, spawning, and tree shutdown.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Launcher-only control endpoint a service exposes for graceful shutdown.
/// Reached on the service's internal loopback port with the internal guard
/// token; never routed through the public proxy nor reachable from a browser.
#[derive(Clone)]
pub struct ControlEndpoint {
    pub addr: SocketAddr,
    pub token: String,
}

pub struct Service {
    pub name: &'static str,
    pub child: Child,
    pub log_path: PathBuf,
    /// Some for services accepting a graceful-stop request (backend);
    /// None for services stopped only by signal/force (frontend).
    pub control: Option<ControlEndpoint>,
}

// Rotate the previous log to .1 and open a fresh append-mode log file.
fn open_log(log_dir: &Path, name: &str) -> Result<(File, PathBuf), String> {
    fs::create_dir_all(log_dir)
        .map_err(|e| format!("Cannot create {}: {}", log_dir.display(), e))?;
    let path = log_dir.join(format!("{}.log", name));
    let previous = log_dir.join(format!("{}.log.1", name));
    if path.exists() {
        let _ = fs::rename(&path, &previous);
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("Cannot open {}: {}", path.display(), e))?;
    Ok((file, path))
}

// Spawn a service with stdout/stderr redirected to its own log file.
pub fn spawn_service(
    name: &'static str,
    command: &mut Command,
    log_dir: &Path,
) -> Result<Service, String> {
    let (log, log_path) = open_log(log_dir, name)?;
    let stderr = log.try_clone().map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // PDEATHSIG is tied to the *thread* that spawns the child. The launcher
        // spawns services from a long-lived thread, so thread death == process
        // death here. Preserve this invariant if the supervisor is ever moved.
        #[cfg(target_os = "linux")]
        let parent_pid = std::process::id() as libc::pid_t;
        unsafe {
            command.pre_exec(move || {
                libc::setpgid(0, 0);
                #[cfg(target_os = "linux")]
                {
                    // SIGTERM (not SIGKILL) so uvicorn/Node can drain and close
                    // their own children (e.g. Playwright browsers) on exit.
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    // Race: the parent may have died between fork and prctl.
                    if libc::getppid() != parent_pid {
                        // The launcher's SIGTERM handler is inherited across
                        // fork; restore the default so this actually terminates.
                        libc::signal(libc::SIGTERM, libc::SIG_DFL);
                        libc::kill(libc::getpid(), libc::SIGTERM);
                    }
                }
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW (0x08000000): stop the child (Python, Node) from
        // allocating its own console window. Required because the launcher
        // runs with windows_subsystem = "windows" and has no console to inherit.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(stderr))
        .spawn()
        .map_err(|e| format!("Failed to start {}: {}", name, e))?;
    Ok(Service { name, child, log_path, control: None })
}

/// Bounded window a graceful service gets to exit on its own before force.
const GRACEFUL_TIMEOUT: Duration = Duration::from_secs(10);

/// Ask the backend to stop gracefully via its launcher-only control path.
/// Best-effort: any failure simply falls through to the force-stop path.
fn request_graceful_stop(control: &ControlEndpoint) {
    let Ok(mut stream) = TcpStream::connect_timeout(&control.addr, Duration::from_secs(2)) else {
        return;
    };
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let req = format!(
        "POST /__peldrun_shutdown HTTP/1.1\r\nHost: 127.0.0.1\r\nx-peldrun-internal: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        control.token
    );
    let _ = stream.write_all(req.as_bytes());
    let _ = stream.flush();
    // Drain the small reply so the server observes a complete request.
    let mut buf = [0u8; 256];
    let _ = stream.read(&mut buf);
}

// Stop services in reverse start order: graceful first (where supported),
// then a bounded wait, then force-stop whatever is still alive.
pub fn stop_all(services: &mut [Service]) {
    // Phase 1: request graceful shutdown where a control endpoint exists.
    // The backend drains in-flight requests and closes its databases cleanly.
    for service in services.iter().rev() {
        if let Some(control) = &service.control {
            println!("Stopping {} (graceful)...", service.name);
            request_graceful_stop(control);
        }
    }

    // Phase 2: give graceful services a bounded window to exit on their own.
    let deadline = Instant::now() + GRACEFUL_TIMEOUT;
    for service in services.iter_mut().rev() {
        if service.control.is_some() {
            while Instant::now() < deadline {
                match service.child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                    Err(_) => break,
                }
            }
        }
    }

    // Phase 3: force-stop whatever is still alive (reverse start order).
    for service in services.iter_mut().rev() {
        if matches!(service.child.try_wait(), Ok(Some(_))) {
            continue;
        }
        println!("Stopping {} (process tree)...", service.name);
        #[cfg(unix)]
        unsafe {
            libc::kill(-(service.child.id() as i32), libc::SIGTERM);
        }
        #[cfg(windows)]
        {
            let pid = service.child.id().to_string();
            let _ = Command::new("taskkill")
                .args(["/PID", pid.as_str(), "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }

    #[cfg(unix)]
    std::thread::sleep(Duration::from_secs(2));

    for service in services.iter_mut().rev() {
        #[cfg(unix)]
        unsafe {
            libc::kill(-(service.child.id() as i32), libc::SIGKILL);
        }
        let _ = service.child.kill();
        let _ = service.child.wait();
    }
}
