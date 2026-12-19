# backend/peldrun/storage_paths.py
"""
Centralized storage path resolution for PELDRUN core and web layers.

All persistent state (SQLite databases, metadata caches, budgets,
installed store payloads, MCP settings, vault and source-control
data) lives under a single writable storage root. This module is
the single source of truth for that root.

Layout under the storage root:
    store/{tools,agents,skills,providers,extensions,oauth_providers}/
    mcp/{settings.json, tool_cache/}
    data/{models_vault.json, source_control/, *_catalog_remote_cache.json}
    models_metadata.json, models_budget.json, peldrun_monitor.db
    chats/, projects/, runtime databases, artifacts/

Consumers:
    - peldrun.runtime.pricing_store / usage_store / store / search_usage_store
    - peldrun.artifacts.store
    - omweb.config (STORAGE_ROOT)
    - omweb.agent_bridge_parts.dispatcher
    - omweb.resource_monitor.config
    - omweb store routers, agents storage, tools registry/catalog,
      extensions (MCP, OAuth), provider packages (via the helpers below)

Design rules:
    - The root is anchored via __file__, NOT the current working
      directory. Launching the app from any subdirectory produces
      the same paths.
    - ``PELDRUN_STORAGE_ROOT`` overrides the anchor for deployments
      that keep storage on a separate volume (packaged desktop
      installs, Docker volumes, network shares, encrypted containers).
    - Directory creation failures raise ``StorageRootError`` with an
      actionable message instead of logging a warning and returning
      an unusable path.
    - The module has zero dependencies on omweb or on any other
      PELDRUN subsystem, so it can be imported from the earliest
      possible bootstrap point.
"""

from __future__ import annotations

import logging
import os
import tempfile
from pathlib import Path

logger = logging.getLogger("peldrun.storage_paths")

#: Environment variable that overrides the storage root.
ENV_STORAGE_ROOT = "PELDRUN_STORAGE_ROOT"

#: Optional override for the repository root (rarely needed).
ENV_REPO_ROOT = "PELDRUN_REPO_ROOT"

#: Recognized store payload kinds installed under ``store/``.
_STORE_KINDS = frozenset(
    {"tools", "agents", "skills", "providers", "extensions", "oauth_providers"}
)


class StorageRootError(RuntimeError):
    """Raised when the storage root cannot be created or written.

    The message always names the offending path and the environment
    variable that fixes it, so packaged installs fail loudly at
    bootstrap instead of silently losing user data later.
    """


def get_repo_root() -> Path:
    """Locate the PELDRUN repository root, independent of CWD.

    Detection strategy (in order):
        1. ``PELDRUN_REPO_ROOT`` environment variable.
        2. ``__file__``-based detection:
           - Embedded install: ``backend/peldrun/storage_paths.py``
             -> repo root is two levels up from ``peldrun/``.
           - Standalone install: ``peldrun/storage_paths.py``
             -> repo root is one level up from ``peldrun/``.
        3. Defensive fallback: grandparent of ``__file__``.

    The function never consults the current working directory, so
    callers can launch the application from any subdirectory and
    get the same result.
    """
    env = os.environ.get(ENV_REPO_ROOT, "").strip()
    if env:
        return Path(env).expanduser().resolve()

    here = Path(__file__).resolve()

    # Embedded install: backend/peldrun/storage_paths.py
    # here.parent.parent.parent is the repo root.
    grandparent = here.parent.parent.parent
    if (grandparent / "backend" / "peldrun" / "__init__.py").exists():
        return grandparent

    # Standalone install: peldrun/storage_paths.py
    # here.parent.parent is the repo root.
    parent = here.parent.parent
    if (parent / "peldrun" / "__init__.py").exists():
        return parent

    # Fallback: use grandparent (better than CWD-relative)
    logger.warning(
        "Could not confidently detect PELDRUN repo root; using %s. "
        "Set PELDRUN_REPO_ROOT to override.",
        grandparent,
    )
    return grandparent


def _ensure_dir(path: Path) -> Path:
    """Create ``path`` and its parents, or raise a diagnosable error."""
    try:
        path.mkdir(parents=True, exist_ok=True)
    except OSError as exc:
        raise StorageRootError(
            f"Cannot create storage directory {path} ({exc}). "
            f"Set {ENV_STORAGE_ROOT} to a writable per-user directory; "
            "packaged application bundles are read-only at runtime."
        ) from exc
    return path


def get_storage_root() -> Path:
    """Return the absolute storage root, creating it if missing.

    Priority:
        1. ``PELDRUN_STORAGE_ROOT`` environment variable.
        2. ``<repo_root>/storage``.

    Raises:
        StorageRootError: If the root cannot be created.
    """
    env = os.environ.get(ENV_STORAGE_ROOT, "").strip()
    if env:
        root = Path(env).expanduser().resolve()
    else:
        root = (get_repo_root() / "storage").resolve()
    return _ensure_dir(root)


def get_storage_file(relative_name: str) -> Path:
    """Return an absolute path to ``relative_name`` inside the storage root.

    Args:
        relative_name: File name relative to the storage root,
            e.g. ``"peldrun_runtime.db"``. Leading slashes are
            stripped so the result is always inside the root.

    Returns:
        Absolute path under ``get_storage_root()``. The parent
        directory is guaranteed to exist.

    Raises:
        StorageRootError: If the parent directory cannot be created.
    """
    root = get_storage_root()
    clean = relative_name.lstrip("/")
    path = root / clean
    _ensure_dir(path.parent)
    return path


def get_data_root() -> Path:
    """Writable root for vault, source-control state and catalog caches.

    Mirrors the legacy ``backend/data`` layout under the storage root
    so the one-time migration is a 1:1 base swap.
    """
    return _ensure_dir(get_storage_root() / "data")


def get_store_root() -> Path:
    """Writable root for installed store payloads (all kinds)."""
    return _ensure_dir(get_storage_root() / "store")


def get_store_dir(kind: str) -> Path:
    """Return the writable install directory for a store payload kind.

    Args:
        kind: One of ``tools``, ``agents``, ``skills``, ``providers``,
            ``extensions``, ``oauth_providers``.

    Raises:
        ValueError: If ``kind`` is not a recognized store kind.
        StorageRootError: If the directory cannot be created.
    """
    key = kind.strip().lower()
    if key not in _STORE_KINDS:
        allowed = ", ".join(sorted(_STORE_KINDS))
        raise ValueError(f"Unknown store kind {kind!r}; expected one of: {allowed}")
    return _ensure_dir(get_store_root() / key)


def get_mcp_root() -> Path:
    """Writable root for MCP settings and per-server tool caches."""
    return _ensure_dir(get_storage_root() / "mcp")


def assert_writable(root: Path) -> None:
    """Verify that ``root`` exists (or can be created) and is writable.

    Performs a real write probe (create, write, fsync, delete) so a
    read-only mount or a restrictive ACL fails here with an actionable
    message instead of surfacing later as a mysterious save failure.

    Raises:
        StorageRootError: If the directory cannot be created or written.
    """
    root = _ensure_dir(Path(root))
    probe = None
    try:
        with tempfile.NamedTemporaryFile(
            prefix=".peldrun_write_probe_", dir=root, delete=False
        ) as handle:
            probe = Path(handle.name)
            handle.write(b"ok")
            handle.flush()
            os.fsync(handle.fileno())
    except OSError as exc:
        raise StorageRootError(
            f"Storage root is not writable: {root} ({exc}). "
            f"Set {ENV_STORAGE_ROOT} to a writable per-user directory."
        ) from exc
    finally:
        if probe is not None:
            try:
                probe.unlink()
            except OSError:
                logger.warning("Could not remove write-probe file %s", probe)


__all__ = [
    "ENV_STORAGE_ROOT",
    "ENV_REPO_ROOT",
    "StorageRootError",
    "get_repo_root",
    "get_storage_root",
    "get_storage_file",
    "get_data_root",
    "get_store_root",
    "get_store_dir",
    "get_mcp_root",
    "assert_writable",
]
