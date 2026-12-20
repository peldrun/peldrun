// desktop/launcher/src/migrate.rs
// Verified storage relocation: copy every file, confirm its SHA-256 on the
// destination, then let the caller switch the saved setting.
//
// Safety contract:
// - The caller must hold the single-instance guard (databases closed).
// - The source is never modified or deleted; after a successful move the
//   user decides when to remove the old tree.
// - The destination must be empty, outside the install tree, and must not
//   overlap the source in either direction.
// - Symlinks and special files are refused during a pre-scan, before any
//   copying starts. Empty directories are preserved.
// - A checksum mismatch aborts the move; the source remains authoritative.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::settings;

const CHUNK: usize = 1024 * 1024;

pub struct MoveReport {
    pub files: usize,
    pub bytes: u64,
}

struct Scan {
    dirs: Vec<PathBuf>,
    files: Vec<(PathBuf, u64)>,
    total_bytes: u64,
}

pub fn move_storage(
    source: &Path,
    dest: &Path,
    install_root: Option<&Path>,
) -> Result<MoveReport, String> {
    if !source.is_dir() {
        return Err(format!(
            "Current storage {} does not exist yet. There is nothing to move; use --set-storage-root to choose a location before first use.",
            source.display()
        ));
    }

    // Overlap is checked before validation creates anything at the destination.
    let src_real = settings::canonicalize_lenient(source);
    let dst_real = settings::canonicalize_lenient(dest);
    if settings::is_inside(&dst_real, &src_real) || settings::is_inside(&src_real, &dst_real) {
        return Err(
            "Source and destination overlap; choose a destination outside the current storage tree (and vice versa).".to_string(),
        );
    }

    let warnings = settings::validate_storage_candidate(dest, install_root)?;
    for message in warnings {
        println!("[WARN] {}", message);
    }

    let mut entries = std::fs::read_dir(dest)
        .map_err(|e| format!("Cannot read {}: {}", dest.display(), e))?;
    if let Some(first) = entries.next() {
        let name = first
            .map_err(|e| e.to_string())?
            .file_name()
            .to_string_lossy()
            .into_owned();
        return Err(format!(
            "Destination {} is not empty (contains '{}'). Choose an empty folder so nothing can be overwritten.",
            dest.display(),
            name
        ));
    }

    let mut scan = Scan { dirs: Vec::new(), files: Vec::new(), total_bytes: 0 };
    scan_tree(source, source, &mut scan)?;

    if let Ok(free) = fs2::available_space(dest) {
        if scan.total_bytes > free {
            return Err(format!(
                "Not enough free space at {}: need {} bytes, {} available.",
                dest.display(),
                scan.total_bytes,
                free
            ));
        }
    }

    println!(
        "[MOVE] {} files, {} directories, {:.1} MiB total. Copying with SHA-256 verification ...",
        scan.files.len(),
        scan.dirs.len(),
        scan.total_bytes as f64 / (1024.0 * 1024.0)
    );

    for rel in &scan.dirs {
        let target = dest.join(rel);
        std::fs::create_dir_all(&target)
            .map_err(|e| format!("Cannot create {}: {}", target.display(), e))?;
    }

    let mut bytes = 0u64;
    for (i, (rel, _len)) in scan.files.iter().enumerate() {
        bytes += copy_verified(&source.join(rel), &dest.join(rel))?;
        if (i + 1) % 10 == 0 || i + 1 == scan.files.len() {
            println!(
                "[MOVE] {}/{} files verified ({:.1} MiB)",
                i + 1,
                scan.files.len(),
                bytes as f64 / (1024.0 * 1024.0)
            );
        }
    }

    Ok(MoveReport { files: scan.files.len(), bytes })
}

fn scan_tree(current: &Path, base: &Path, out: &mut Scan) -> Result<(), String> {
    let entries = std::fs::read_dir(current)
        .map_err(|e| format!("Cannot read {}: {}", current.display(), e))?;
    for entry in entries {
        let entry =
            entry.map_err(|e| format!("Cannot enumerate {}: {}", current.display(), e))?;
        let path = entry.path();
        let rel = path.strip_prefix(base).map_err(|e| e.to_string())?.to_path_buf();
        let ft = entry
            .file_type()
            .map_err(|e| format!("Cannot inspect {}: {}", path.display(), e))?;
        if ft.is_symlink() {
            return Err(format!(
                "Storage contains a symlink ({}). Relocation supports regular files and directories only; resolve it first.",
                path.display()
            ));
        }
        if ft.is_dir() {
            out.dirs.push(rel);
            scan_tree(&path, base, out)?;
        } else if ft.is_file() {
            let len = entry
                .metadata()
                .map_err(|e| format!("Cannot stat {}: {}", path.display(), e))?
                .len();
            out.total_bytes += len;
            out.files.push((rel, len));
        } else {
            return Err(format!(
                "Storage contains a special file ({}) that cannot be relocated.",
                path.display()
            ));
        }
    }
    Ok(())
}

fn copy_verified(src: &Path, dst: &Path) -> Result<u64, String> {
    let mut reader = std::fs::File::open(src)
        .map_err(|e| format!("Cannot open {}: {}", src.display(), e))?;
    let mut writer = std::fs::File::create(dst)
        .map_err(|e| format!("Cannot create {}: {}", dst.display(), e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    let mut total = 0u64;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Cannot read {}: {}", src.display(), e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        writer
            .write_all(&buf[..n])
            .map_err(|e| format!("Cannot write {}: {}", dst.display(), e))?;
        total += n as u64;
    }
    writer
        .flush()
        .map_err(|e| format!("Cannot flush {}: {}", dst.display(), e))?;
    drop(writer);

    let expected: [u8; 32] = hasher.finalize().into();
    let actual = hash_file(dst)?;
    if expected != actual {
        return Err(format!(
            "SHA-256 mismatch after copying {} -> {}. The destination file is corrupt; the source is untouched.",
            src.display(),
            dst.display()
        ));
    }
    Ok(total)
}

fn hash_file(path: &Path) -> Result<[u8; 32], String> {
    let mut file = std::fs::File::open(path)
        .map_err(|e| format!("Cannot open {}: {}", path.display(), e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Cannot read {}: {}", path.display(), e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn scratch(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "peldrun-migrate-{}-{}-{}",
            tag,
            std::process::id(),
            n
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn hash_file_matches_known_vector() {
        let dir = scratch("hash");
        let f = dir.join("abc.txt");
        std::fs::write(&f, b"abc").unwrap();
        let digest = hash_file(&f).unwrap();
        let mut hex = String::new();
        for b in digest {
            hex.push_str(&format!("{:02x}", b));
        }
        assert_eq!(
            hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn moves_tree_and_keeps_source() {
        let base = scratch("move");
        let src = base.join("src");
        let dst = base.join("dst");
        std::fs::create_dir_all(src.join("nested")).unwrap();
        std::fs::write(src.join("a.db"), b"database-bytes").unwrap();
        std::fs::write(src.join("nested").join("b.bin"), vec![7u8; 4096]).unwrap();
        let report = move_storage(&src, &dst, None).unwrap();
        assert_eq!(report.files, 2);
        assert_eq!(std::fs::read(dst.join("a.db")).unwrap(), b"database-bytes");
        assert_eq!(
            std::fs::read(dst.join("nested").join("b.bin")).unwrap(),
            vec![7u8; 4096]
        );
        assert!(src.join("a.db").is_file(), "source must be preserved");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn refuses_non_empty_destination() {
        let base = scratch("nonempty");
        let src = base.join("src");
        let dst = base.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a"), b"x").unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("occupied"), b"y").unwrap();
        assert!(move_storage(&src, &dst, None).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn refuses_overlapping_destination() {
        let base = scratch("overlap");
        let src = base.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a"), b"x").unwrap();
        assert!(move_storage(&src, &src.join("child"), None).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn refuses_missing_source() {
        let base = scratch("missing");
        assert!(move_storage(&base.join("nope"), &base.join("dst"), None).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlinks() {
        let base = scratch("symlink");
        let src = base.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("real"), b"x").unwrap();
        std::os::unix::fs::symlink(src.join("real"), src.join("link")).unwrap();
        assert!(move_storage(&src, &base.join("dst"), None).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
