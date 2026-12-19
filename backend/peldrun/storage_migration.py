# backend/peldrun/storage_migration.py
"""
One-time migration of legacy beside-code state into the unified
writable storage root.

Legacy anchors (kept in place, read-only after migration):

    backend/storage/**  ->  STORAGE_ROOT/**
    backend/data/**     ->  STORAGE_ROOT/data/**

The mapping preserves relative paths, so the migration is a pure
base swap and every consumer keeps its existing sub-layout.

Called once at backend bootstrap, BEFORE any router, store, or
database module is imported or opened. The desktop launcher only
sets PELDRUN_STORAGE_ROOT; it never migrates data itself.

Guarantees
----------
* Copy, never move. Legacy files are left untouched so rolling back
  to an older build still finds its data where it expects it.
* Per-file atomicity: stream into a temporary sibling, fsync,
  verify size + SHA-256, then os.replace. A crash never leaves a
  half-written destination file.
* Idempotent and resumable. Identical existing destinations are
  counted as already present; differing destinations win (decision
  D9: the legacy copy is kept and reported as a conflict). The
  completion marker is written only when a run finishes without
  errors, so a failed run is retried on the next bootstrap.
* SQLite groups: ``*.db`` / ``*.sqlite`` / ``*.sqlite3`` travel with
  their ``-wal`` / ``-shm`` / ``-journal`` siblings as one unit. If
  any member conflicts, the whole group is skipped, so a database
  is never paired with a foreign WAL.
* Secrets: permissions and timestamps are preserved (copystat).
  File contents are never logged; only relative names and counts.

Excluded subtrees (decision D10)
--------------------------------
Virtual environments embed absolute paths (script shebangs,
activate scripts, entry-point launchers). A copied venv is broken
at the new location, and the provider installer's "reuse existing
venv" check would silently trust it. Directories named
``environments``, ``venv`` or ``.venv`` under ``store/`` are
therefore skipped and reported; the provider package manager
rebuilds them from the copied ``versions/<v>/`` payloads (its
conflict check treats a missing venv as a fresh install).
Transient ``.staging`` directories under ``store/`` are skipped as
well: they are orphaned install scratch space, not user data.
Pass ``skip_venvs=False`` to copy everything (not recommended).

Concurrency
-----------
Must run before services start, under the launcher's single-
instance guard. This module does not implement its own process
lock.

Manual usage
------------
    python -m peldrun.storage_migration [--backend-dir PATH]
                                        [--include-venvs]
"""

from __future__ import annotations

import argparse
import hashlib
import json
import logging
import os
import shutil
import time
from dataclasses import asdict, dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional, Tuple

from peldrun.storage_paths import (
    StorageRootError,
    assert_writable,
    get_storage_root,
)

logger = logging.getLogger("peldrun.storage_migration")

#: Schema version of the completion marker.
MIGRATION_VERSION = 1

#: Completion marker written under the storage root after a clean run.
MARKER_NAME = ".storage_migration_v1.json"

#: Suffix for in-progress temporary copies (cleaned up on resume).
_TMP_SUFFIX = ".peldrun-migrate-tmp"

#: SQLite database suffixes whose sidecar files must travel as a group.
_SQLITE_SUFFIXES = (".db", ".sqlite", ".sqlite3")
_SQLITE_SIDECARS = ("-wal", "-shm", "-journal")

#: Non-relocatable / transient directory names skipped under store/.
_SKIP_DIR_NAMES = frozenset({"environments", "venv", ".venv", ".staging"})

_HASH_CHUNK = 1024 * 1024

#: Optional progress sink: (phase, done_files, total_files).
ProgressCallback = Callable[[str, int, int], None]


@dataclass
class MigrationReport:
    """Outcome of one migration attempt (safe to expose in diagnostics)."""

    status: str  # "migrated" | "skipped" | "no_legacy" | "partial"
    storage_root: str
    copied: int = 0
    already_present: int = 0
    bytes_copied: int = 0
    conflicts: List[str] = field(default_factory=list)
    skipped_dirs: List[str] = field(default_factory=list)
    errors: List[str] = field(default_factory=list)
    duration_ms: int = 0
    marker_written: bool = False

    def to_dict(self) -> Dict[str, Any]:
        return asdict(self)


def _default_backend_dir() -> Path:
    """Legacy anchor: this module lives at backend/peldrun/."""
    return Path(__file__).resolve().parent.parent


def _sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(_HASH_CHUNK), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _files_equal(a: Path, b: Path) -> bool:
    """Size + SHA-256 equality; any read failure means 'not equal'."""
    try:
        if a.stat().st_size != b.stat().st_size:
            return False
        return _sha256(a) == _sha256(b)
    except OSError:
        return False


def _fsync_dir(path: Path) -> None:
    """Best-effort directory fsync (POSIX only) for rename durability."""
    if os.name != "posix":
        return
    try:
        fd = os.open(path, os.O_RDONLY)
    except OSError:
        return
    try:
        os.fsync(fd)
    except OSError:
        pass
    finally:
        os.close(fd)


def _copy_atomic(src: Path, dest: Path) -> int:
    """Copy one file atomically; return bytes copied.

    Stream -> fsync -> copystat -> verify size + SHA-256 -> replace.
    The temporary sibling is removed on any failure.
    """
    dest.parent.mkdir(parents=True, exist_ok=True)
    tmp = dest.with_name(dest.name + _TMP_SUFFIX)
    size = src.stat().st_size
    try:
        with open(src, "rb") as fsrc, open(tmp, "wb") as fdst:
            shutil.copyfileobj(fsrc, fdst, length=_HASH_CHUNK)
            fdst.flush()
            os.fsync(fdst.fileno())
        shutil.copystat(src, tmp)
        if tmp.stat().st_size != size or _sha256(tmp) != _sha256(src):
            raise OSError(f"post-copy verification failed for {src}")
        os.replace(tmp, dest)
        _fsync_dir(dest.parent)
        return size
    finally:
        if tmp.exists():
            try:
                tmp.unlink()
            except OSError:
                pass


def _write_marker_atomic(marker: Path, payload: Dict[str, Any]) -> None:
    marker.parent.mkdir(parents=True, exist_ok=True)
    tmp = marker.with_name(marker.name + _TMP_SUFFIX)
    try:
        with open(tmp, "w", encoding="utf-8") as handle:
            json.dump(payload, handle, indent=2, ensure_ascii=True)
            handle.write("\n")
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(tmp, marker)
        _fsync_dir(marker.parent)
    finally:
        if tmp.exists():
            try:
                tmp.unlink()
            except OSError:
                pass


def _plan_source(
    src: Path, dst_base: Path, apply_store_skips: bool
) -> Tuple[List[List[Tuple[Path, Path, str]]], List[str]]:
    """Build copy units for one legacy source tree.

    A unit is a list of (src_file, dest_file, relative_name) members
    that must be treated together (SQLite group = db + sidecars).
    Excluded directories are pruned from the walk and reported.
    """
    units: List[List[Tuple[Path, Path, str]]] = []
    skipped_dirs: List[str] = []

    for dirpath, dirnames, filenames in os.walk(src, topdown=True):
        rel_dir = Path(dirpath).relative_to(src)
        in_store = bool(rel_dir.parts) and rel_dir.parts[0] == "store"
        if apply_store_skips and in_store:
            kept = []
            for name in sorted(dirnames):
                if name in _SKIP_DIR_NAMES:
                    skipped_dirs.append((rel_dir / name).as_posix())
                else:
                    kept.append(name)
            dirnames[:] = kept
        else:
            dirnames.sort()

        handled = set()
        for name in sorted(filenames):
            if name in handled or name.endswith(_TMP_SUFFIX):
                continue
            file_path = Path(dirpath) / name
            if name.endswith(_SQLITE_SUFFIXES):
                members = [file_path]
                for suffix in _SQLITE_SIDECARS:
                    sidecar = Path(dirpath) / (name + suffix)
                    if sidecar.is_file():
                        members.append(sidecar)
                unit = []
                for member in members:
                    rel = (rel_dir / member.name).as_posix()
                    unit.append((member, dst_base / rel, rel))
                    handled.add(member.name)
                units.append(unit)
            else:
                rel = (rel_dir / name).as_posix()
                units.append([(file_path, dst_base / rel, rel)])
                handled.add(name)

    return units, skipped_dirs


def _notify(
    callback: Optional[ProgressCallback], phase: str, done: int, total: int
) -> None:
    if callback is None:
        return
    try:
        callback(phase, done, total)
    except Exception:
        logger.debug("Progress callback failed (non-fatal).", exc_info=True)


def ensure_storage_migrated(
    backend_dir: Optional[Path] = None,
    *,
    on_progress: Optional[ProgressCallback] = None,
    skip_venvs: bool = True,
) -> MigrationReport:
    """Migrate legacy backend/storage and backend/data into STORAGE_ROOT.

    Idempotent: a completed run is recorded in a marker file and
    subsequent calls return immediately with status "skipped".
    A run with per-file errors does NOT write the marker, so the
    next bootstrap resumes it (already-copied files are detected).

    Raises:
        StorageRootError: If the storage root is unusable. Fail loud
            at bootstrap rather than lose user data later.
    """
    started = time.monotonic()
    root = get_storage_root()
    assert_writable(root)

    marker = root / MARKER_NAME
    if marker.exists():
        return MigrationReport(
            status="skipped",
            storage_root=str(root),
            duration_ms=int((time.monotonic() - started) * 1000),
        )

    backend = (
        Path(backend_dir).expanduser().resolve()
        if backend_dir is not None
        else _default_backend_dir()
    )

    # (source, destination base, apply store exclusions)
    sources = [
        (backend / "storage", root, skip_venvs),
        (backend / "data", root / "data", False),
    ]

    plan: List[List[Tuple[Path, Path, str]]] = []
    skipped_dirs: List[str] = []
    for src, dst_base, apply_skips in sources:
        if not src.is_dir():
            continue
        # Pathological guards: never walk a tree that contains the
        # destination root, or vice versa (self-copy / recursion).
        if src == root or root in src.parents or src in root.parents:
            logger.warning(
                "Skipping legacy source %s: nested with storage root %s.",
                src,
                root,
            )
            continue
        units, skipped = _plan_source(src, dst_base, apply_skips)
        plan.extend(units)
        skipped_dirs.extend(skipped)

    # Remove stale temporary copies from an interrupted previous run.
    for stale in root.rglob("*" + _TMP_SUFFIX):
        try:
            stale.unlink()
        except OSError:
            logger.warning("Could not remove stale temp file %s.", stale)

    total = sum(len(unit) for unit in plan)
    done = 0
    copied = 0
    already_present = 0
    bytes_copied = 0
    conflicts: List[str] = []
    errors: List[str] = []
    _notify(on_progress, "migrating_storage", 0, total)

    for unit in plan:
        # Evaluate every member once: copy / equal / conflict.
        states = []
        for src_file, dest_file, _rel in unit:
            if not dest_file.exists():
                states.append("copy")
            elif _files_equal(src_file, dest_file):
                states.append("equal")
            else:
                states.append("conflict")

        if "conflict" in states:
            # D9: destination wins. Skip the WHOLE unit so a SQLite
            # database is never paired with a foreign sidecar.
            for (_s, _d, rel), state in zip(unit, states):
                if state == "conflict":
                    conflicts.append(rel)
                    logger.warning(
                        "Migration conflict (destination kept): %s", rel
                    )
        else:
            for (src_file, dest_file, rel), state in zip(unit, states):
                if state == "equal":
                    already_present += 1
                    continue
                try:
                    bytes_copied += _copy_atomic(src_file, dest_file)
                    copied += 1
                except OSError as exc:
                    errors.append(f"{rel}: {exc}")
                    logger.error("Migration copy failed for %s: %s", rel, exc)

        done += len(unit)
        _notify(on_progress, "migrating_storage", done, total)

    if errors:
        status = "partial"
    elif copied or already_present:
        status = "migrated"
    else:
        status = "no_legacy"

    report = MigrationReport(
        status=status,
        storage_root=str(root),
        copied=copied,
        already_present=already_present,
        bytes_copied=bytes_copied,
        conflicts=conflicts,
        skipped_dirs=sorted(set(skipped_dirs)),
        errors=errors,
        duration_ms=int((time.monotonic() - started) * 1000),
    )

    if not errors:
        payload = report.to_dict()
        payload["version"] = MIGRATION_VERSION
        payload["timestamp"] = datetime.now(timezone.utc).isoformat()
        payload["marker_written"] = True
        _write_marker_atomic(marker, payload)
        report.marker_written = True

    logger.info(
        "Storage migration %s: copied=%d already=%d conflicts=%d "
        "skipped_dirs=%d errors=%d bytes=%d root=%s",
        report.status,
        copied,
        already_present,
        len(conflicts),
        len(report.skipped_dirs),
        len(errors),
        bytes_copied,
        root,
    )
    return report


def read_migration_marker(root: Optional[Path] = None) -> Optional[Dict[str, Any]]:
    """Return the parsed completion marker, or None (for diagnostics)."""
    base = Path(root) if root is not None else get_storage_root()
    marker = base / MARKER_NAME
    if not marker.is_file():
        return None
    try:
        return json.loads(marker.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        logger.warning("Migration marker at %s is unreadable.", marker)
        return None


def _main() -> int:
    parser = argparse.ArgumentParser(
        description=(
            "Migrate legacy backend/storage and backend/data into the "
            "unified PELDRUN storage root (copy, never move)."
        )
    )
    parser.add_argument(
        "--backend-dir",
        type=Path,
        default=None,
        help="Override the legacy backend directory (tests).",
    )
    parser.add_argument(
        "--include-venvs",
        action="store_true",
        help="Copy virtual environments too (not recommended; they "
        "embed absolute paths and break at the new location).",
    )
    args = parser.parse_args()
    logging.basicConfig(
        level=logging.INFO, format="%(levelname)s %(name)s: %(message)s"
    )
    try:
        report = ensure_storage_migrated(
            args.backend_dir, skip_venvs=not args.include_venvs
        )
    except StorageRootError as exc:
        print(str(exc))
        return 2
    print(json.dumps(report.to_dict(), indent=2))
    return 1 if report.status == "partial" else 0


__all__ = [
    "MIGRATION_VERSION",
    "MARKER_NAME",
    "MigrationReport",
    "ensure_storage_migrated",
    "read_migration_marker",
]


if __name__ == "__main__":
    raise SystemExit(_main())
