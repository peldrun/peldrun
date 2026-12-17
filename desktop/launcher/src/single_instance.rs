// desktop/launcher/src/single_instance.rs
// Single-instance guard.
//
// Windows: a named mutex. The kernel destroys the object when the last handle
// closes, so a force-killed launcher never leaves a stale lock behind, and no
// filesystem ACL or antivirus interaction is involved.
// Other platforms: an exclusive flock on a lock file inside the user data
// directory, released by the kernel when the descriptor closes.
//
// Contract: Ok(Some(guard)) means this process owns the session and must keep
// the guard alive until shutdown. Ok(None) means another launcher is already
// running; the caller hands off to it instead of starting a second copy.
// Err is reserved for real failures (the guard itself could not be created).

use std::path::Path;

#[cfg(windows)]
pub struct InstanceGuard {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(not(windows))]
pub struct InstanceGuard {
    _file: std::fs::File,
}

// One launcher per user session. Keep the guard alive until shutdown.
#[cfg(windows)]
pub fn acquire(_user_data: &Path) -> Result<Option<InstanceGuard>, String> {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    // "Local\" scopes the object to the current interactive session.
    let name: Vec<u16> = "Local\\PELDRUN.Launcher\0".encode_utf16().collect();

    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if handle.is_null() {
            return Err(format!(
                "Cannot create the single-instance mutex: {}",
                std::io::Error::last_os_error()
            ));
        }
        // Read the error code before any other Win32 call can overwrite it.
        let already_exists = GetLastError() == ERROR_ALREADY_EXISTS;
        if already_exists {
            windows_sys::Win32::Foundation::CloseHandle(handle);
            return Ok(None);
        }
        Ok(Some(InstanceGuard { handle }))
    }
}

#[cfg(not(windows))]
pub fn acquire(user_data: &Path) -> Result<Option<InstanceGuard>, String> {
    use fs2::FileExt;

    std::fs::create_dir_all(user_data)
        .map_err(|e| format!("Cannot create {}: {}", user_data.display(), e))?;
    let path = user_data.join("launcher.lock");
    // Lock file: its content is irrelevant and must persist across runs; the
    // flock is held on the inode. Create if missing, never truncate.
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|e| format!("Cannot open {}: {}", path.display(), e))?;

    if let Err(e) = file.try_lock_exclusive() {
        if e.kind() == std::io::ErrorKind::WouldBlock {
            return Ok(None);
        }
        return Err(format!("Cannot lock {}: {}", path.display(), e));
    }
    Ok(Some(InstanceGuard { _file: file }))
}

#[cfg(windows)]
impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}
