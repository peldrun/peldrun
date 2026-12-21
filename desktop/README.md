<!-- desktop/README.md -->
# PELDRUN Desktop — Build, Run, and Release Guide

PELDRUN Desktop ships the full PELDRUN application (FastAPI backend + Next.js frontend)
as a native, self-contained desktop app. **It does not use Electron.** The shell is a
native **Rust launcher** that:

1. Starts the **backend** (FastAPI on an embedded, hash-locked Python) and the
   **frontend** (Next.js standalone on an embedded, checksum-verified Node) as two
   local child processes.
2. Serves everything through a **reverse proxy on one fixed origin**:
   `http://127.0.0.1:13088`, opened in the system's default browser.
3. Protects the session (cookie + one-time ticket + internal guard token), enforces
   a single running instance, and cleans up child processes on exit.

There is no embedded WebView window. The UI lives in a browser tab; app control
(Open / Exit) is via the system tray icon (Windows and Linux; see platform status).

> **Read [Known limitations](#16-known-limitations--roadmap) before relying on any
> packaging or release step.** Installers are currently **unsigned**, and macOS has
> no tray/GUI exit yet. No platform is considered "supported" until a real
> install-and-run test passes on it (decision D8).

---

## Table of contents

1. [Platform status](#1-platform-status)
2. [Architecture](#2-architecture)
3. [Directory layout](#3-directory-layout)
4. [Build layers and reproducibility](#4-build-layers-and-reproducibility)
5. [Requirements](#5-requirements)
6. [Development and local builds](#6-development-and-local-builds)
7. [Testing and quality gates](#7-testing-and-quality-gates)
8. [Packaging and installers](#8-packaging-and-installers)
9. [End-user guide](#9-end-user-guide)
10. [Security model](#10-security-model)
11. [Releasing a new version (full procedure)](#11-releasing-a-new-version-full-procedure)
12. [CI/CD pipelines reference](#12-cicd-pipelines-reference)
13. [Troubleshooting](#13-troubleshooting)
14. [Environment variables reference](#14-environment-variables-reference)
15. [Docker (servers)](#15-docker-servers)
16. [Known limitations / roadmap](#16-known-limitations--roadmap)
17. [Additional documents](#17-additional-documents)

---

## 1. Platform status

| Platform | Builds in CI | Packaged smoke in CI | Tray / GUI exit | Real-device gate (D8) |
| --- | --- | --- | --- | --- |
| Windows x64 | Yes | Yes (tree + silent install/uninstall) | Yes (native Win32 tray + splash) | Passed (GATE-2, GATE-3) |
| Linux x64 | Yes | Yes (tree, under Xvfb) | Yes (GTK/AppIndicator tray; regression test in CI) | Not yet |
| Linux arm64 | Yes | Yes (tree, under Xvfb) | Yes (same stack) | Not yet |
| macOS arm64 | Yes | Yes (tree) | **No tray yet** — exit via Ctrl+C/Enter in a terminal, or Activity Monitor | Not yet |
| macOS x64 | Yes | Yes (tree) | Same as arm64 | Not yet |
| Windows arm64 | **Not supported** | — | — | — |

Notes:

- Linux/macOS have no native splash window; the launcher opens the browser early on
  a local **boot progress page** served by the proxy, which switches to the app when
  startup completes. Windows has a native Win32 splash.
- The Linux tray runs on a dedicated thread with its own event loop
  (`tao` `with_any_thread`), embeds its PNG icon in the binary, and requires a
  graphical session (`DISPLAY` or `WAYLAND_DISPLAY`). Without one, the launcher
  prints a clear message and you stop it with Ctrl+C/Enter.
- On macOS the tray is deferred (it requires the main-thread event loop). When the
  `.app` is launched from Finder there is no terminal, so the only exit is
  Activity Monitor / `kill`. Plan for this before distributing to macOS users.

---

## 2. Architecture

```text
Browser ──► http://127.0.0.1:13088        (the ONLY public port; fixed forever)
              │
              │  launcher (Rust): Host / Origin / cookie checks, then routing
              ├── /api and /api/*  ──► backend   (dynamic loopback port)
              └── everything else  ──► frontend  (dynamic loopback port)
```

- Every socket binds `127.0.0.1` only. Nothing is exposed to the network.
- **Port 13088 is part of the origin and must never change after release** —
  changing it wipes users' `localStorage` and cookies. If the port is busy, boot
  fails with a clear error.
- The backend binds port `0` itself and writes the number to `run/backend.port`.
  The frontend gets a reserved port and retries up to 3 times on conflict.
- The proxy streams SSE and long responses without buffering and supports
  WebSocket upgrades (101 → raw byte tunnel).
- Before the services exist, the proxy serves a local boot progress page
  (and `503` for API calls), so the browser always shows honest startup state.

### Boot stages (shown in the splash / progress page and `run/status.json`)

`Checking installation` → `Verifying environment` → `Python` → `Node` →
`Playwright` → `Backend` → `Frontend` → `Verifying public routes` → `Opening browser`

Timeouts: backend port file 60 s; backend health 180 s; frontend readiness 120 s
(300 s in development mode).

### Launcher module map

| Responsibility | File |
| --- | --- |
| Resource discovery (dev / packaged) | `launcher/src/paths.rs` |
| `env.json` manifest, Python/Node resolution | `launcher/src/runtime.rs` |
| Process spawn, logs, graceful + forced stop | `launcher/src/services.rs` |
| OS containment (Windows Job Object; Unix process groups) | `launcher/src/job.rs` |
| Reverse proxy + boot progress mode | `launcher/src/proxy.rs` |
| Session, ticket, Host/Origin checks | `launcher/src/security.rs` |
| Single-instance lock | `launcher/src/single_instance.rs` |
| Second-launch handoff (local IPC) | `launcher/src/activate.rs` |
| Boot status reporting | `launcher/src/status.rs` |
| First-run setup wizard (browser-based) | `launcher/src/setup.rs`, `setup_page.html` |
| Launcher settings + storage/config resolution | `launcher/src/settings.rs` |
| Storage relocation with SHA-256 verification | `launcher/src/migrate.rs` |
| Tray / splash | `tray.rs` (Win), `tray_unix.rs` (Linux/mac), `ui/splash.rs` (Win), `splash_unix.rs` |
| Logging | `launcher/src/logger.rs` |

### Shutdown behavior

- **Graceful backend stop:** the launcher calls a launcher-only control path
  (`/__peldrun_shutdown`) on the backend's internal port, authenticated with the
  internal guard token. The injected ASGI guard sets uvicorn's `should_exit`, so
  in-flight requests drain and databases close cleanly. This works identically on
  all platforms (no console-event plumbing) and is never reachable from the browser.
- The backend gets a bounded 10 s grace window; anything still alive afterwards is
  force-stopped (Windows: `taskkill /T /F`; Unix: `SIGTERM` to the process group,
  then `SIGKILL` after 2 s).
- Shutdown triggers: tray **Exit**, **Enter** in a terminal, **Ctrl+C**, or a newline
  written to the launcher's stdin by a test harness. EOF / null stdin is ignored
  (release builds have no console; the smoke harness uses a null stdin).
- On Windows, a Job Object with `KILL_ON_JOB_CLOSE` guarantees children die with the
  launcher even on a force kill. On Unix, containment is process groups only — a
  force-killed launcher can orphan children (see limitations).

---

## 3. Directory layout

```text
desktop/
  launcher/               Rust project (Cargo.toml, Cargo.lock, Packager.toml, src/)
  scripts/
    prepare-env.mjs       Embedded Python + locked packages + Node + Chromium + env.json
    prepare-code.mjs      Backend + config (secrets blanked) + byte-compile + trim
    prepare-frontend.mjs  Next.js standalone build staging
    stage-packaged.mjs    Assemble a runnable packaged tree (no installer needed)
    lock-env.mjs          Generate locks/*.txt from backend/requirements.txt (needs uv)
    security-tests.mjs    16-check security matrix against a real launcher
    smoke-packaged.mjs    Packaged-tree and Windows-installer smoke gates
    backend-smoke.py      Backend-only startup + /api/health check
    build-lite-installer.mjs  Build the Windows online (lite) installer
    stamp-version.mjs     Single-source version stamping / drift check / tag guard
    generate-icon-assets.ps1 / generate-installer-images.ps1  Artwork generators
    lib/node-runtime.mjs  Node download + sha256 verification helper
  locks/                  Per-platform pip locks (pins + sha256)
  env-config.json         Python (PBS) tag, Node version + per-platform sha256, flags
  installer/online.nsi    Windows lite (online) installer script
  assets/icons/           Icons (icon.ico, icon.icns, tray PNG, etc.)
  docs/                   security.md, CODE_SIGNING.md, desktop-audit/ (historical)
```

Generated and **never committed**: `build/`, `.cache/`, `launcher/target/`,
`launcher/.dev-data/`.

---

## 4. Build layers and reproducibility

| Layer | Content | Produced by |
| --- | --- | --- |
| **launcher** | The Rust executable | `cargo build --release` |
| **env** | Python 3.12 (python-build-standalone) + hash-locked packages + Node 22 + Chromium | `prepare-env.mjs` |
| **code** | `backend/` and `config/` (secrets blanked, byte-compiled) | `prepare-code.mjs` |
| **frontend** | Next.js standalone server | `prepare-frontend.mjs` |

Reproducibility guarantees:

- Python is pinned by the PBS tag in `env-config.json` (`pbsTag`) and verified
  against the upstream `SHA256SUMS`.
- Node is pinned by version **and** sha256 per platform (`env-config.json nodeDist`).
- Python packages install from `locks/<platform>.txt` with
  `pip install --require-hashes --no-deps`. Adding a dependency requires
  regenerating locks (`npm run lock`); CI's `lock-check` fails if you forget.
- `env.json` is the contract between build and launcher: `id`, `platform`, `python`,
  `node`, `nodeVersion`, `verified` (plus archive `file`/`url`/`sha256`/`size` when
  archiving is enabled). The launcher **rejects** an environment built for another
  platform or a Node version that disagrees with the manifest. In packaged mode it
  **never** falls back to `PATH`.
- The environment id hashes the lock + Python + Node + env revision + flags, so each
  platform publishes its own immutable `env-<id>` archive (used by the lite installer).
- Build the environment **on the target platform** — it is per-OS/per-arch.

---

## 5. Requirements

| Tool | Purpose |
| --- | --- |
| Node **22** | `desktop/scripts` and the frontend build (CI pins 22) |
| Rust (stable) | Building the launcher |
| `uv` | `npm run lock` only |
| `cargo-packager` **0.11.8** | Building installers (CI pins this version) |
| NSIS 3.x | The Windows lite installer (`makensis` on PATH) |
| Linux only | `libgtk-3-dev libappindicator3-dev libxdo-dev` (+ `xvfb` for CI tests) |
| Internet at build time | Downloading Python, Node, Chromium, and Google fonts (`next/font/google`) |

No `npm install` is needed inside `desktop/` — its `package.json` contains scripts only.

---

## 6. Development and local builds

Daily development is unchanged: run the backend and frontend as usual
(`start-backend.ps1`, `next dev`). The `desktop/` scripts are build tooling and are
never shipped to users.

### Run the launcher from a checkout (dev mode)

```powershell
cd desktop
node scripts/prepare-env.mjs        # once; add PELDRUN_SKIP_BROWSERS=1 to speed up
cargo run --manifest-path launcher/Cargo.toml
```

Dev mode: backend runs from `backend/` directly; frontend uses
`desktop/build/frontend` if present, else `next dev` from `frontend/`; state/logs go
to `launcher/.dev-data/`. Debug builds keep a console and stop on Enter.

### Build and try a packaged tree (no installer)

```powershell
cd desktop
node scripts/prepare-env.mjs
node scripts/prepare-code.mjs
node scripts/prepare-frontend.mjs
cargo build --release --manifest-path launcher/Cargo.toml
node scripts/stage-packaged.mjs --release     # output: desktop/build/packaged
./build/packaged/peldrun-launcher             # peldrun-launcher.exe on Windows
```

Shortcuts: `npm run prepare:all`, `npm run launcher`, `npm run stage`, `npm run lite`.

### When you change things

| If you… | Then… |
| --- | --- |
| Add a Python dependency | Edit `backend/requirements.txt`, `pip install uv`, `cd desktop && npm run lock`, commit `locks/`. The env id changes on purpose. CI `lock-check` enforces this. |
| Add files outside `backend/`, `frontend/`, `config/` | Include them in `prepare-code.mjs` **and** `Packager.toml`. |
| Write files beside the code | **Fails in packaged installs** (install dir is read-only in most cases). Use the storage root / user data dir. CI `storage-guard` enforces this for the backend. |
| Import a Windows-only module in the backend | Breaks macOS/Linux. CI `backend-smoke` catches it. |
| Want to change port 13088 | **Don't, after release** — it wipes users' browser data. |

---

## 7. Testing and quality gates

```powershell
# Launcher (same check as CI: warnings are errors)
cd desktop/launcher
cargo clippy --all-targets -- -D warnings
cargo test

# Security matrix (spawns a REAL launcher; verifies clean shutdown)
cargo build --manifest-path desktop/launcher/Cargo.toml
node desktop/scripts/security-tests.mjs                 # dev binary
node desktop/scripts/stage-packaged.mjs
node desktop/scripts/security-tests.mjs --packaged      # staged packaged tree

# Packaged smoke (boot -> running -> negative probes -> stop -> no orphans)
node desktop/scripts/smoke-packaged.mjs --tree desktop/build/packaged
# Windows installer smoke (silent install -> ARP/version check -> tree smoke -> uninstall)
node desktop/scripts/smoke-packaged.mjs --installer desktop/launcher/dist/<setup>.exe

# Backend alone
python desktop/scripts/backend-smoke.py
```

The 16-check security matrix covers: missing cookie (401), hardened error headers,
forged Host (421), foreign/missing Origin on unsafe methods (403), wrong/reused
bootstrap ticket (403), ticket exchange (302 + secure cookie), cookie-auth positive
paths, the backend internal guard (direct 403), and graceful shutdown releasing all
ports. Test hooks (`PELDRUN_TEST_SECRETS_FILE`, `PELDRUN_NO_BROWSER`) are explicit
opt-ins and are never set by installers.

CI additionally runs a Linux tray regression test under Xvfb
(`tray_thread_stays_alive`).

---

## 8. Packaging and installers

Configuration lives in `desktop/launcher/Packager.toml` (tool: `cargo-packager`).

| OS | Formats |
| --- | --- |
| Windows | `nsis` and `wix` (full offline installer; prereleases ship NSIS only) |
| macOS | `dmg` (minimum macOS 13.0) |
| Linux | `deb` (with full runtime-library depends) and `appimage` |

Prerequisites — `Packager.toml` expects these to exist before packaging:
`build/env/{python,node,browsers}`, `build/frontend`, `build/env.json`,
`build/backend`, `build/config`. Run `prepare-env` → `prepare-code` →
`prepare-frontend` first. Never package raw repository sources.

```powershell
cargo install cargo-packager --locked --version 0.11.8
cd desktop/launcher
cargo packager --release --formats nsis     # output in launcher/dist
```

NSIS notes: zlib compression (fast for large payloads), per-user or per-machine
install mode, English/Arabic UI with a language selector, and an opt-in uninstaller
checkbox to remove per-user app data (kept by default).

### Windows lite (online) installer

`installer/online.nsi`, built by `scripts/build-lite-installer.mjs`:

- Carries only the launcher + backend + frontend + config + `env.json`.
- Downloads the environment archive from GitHub Releases at install time
  (HTTPS-only, via the OS `curl.exe`), **verifies its SHA-256 before extracting**
  (via PowerShell `Get-FileHash`), then extracts with the OS `tar.exe`.
- The digest baked in at build time is the **published** archive's digest (CI reads
  it back from the release), so a re-published archive can never silently disagree.
- Requires Windows 10 1803+ (ships `curl.exe`/`tar.exe`) and PowerShell.
- Per-user install to `%LOCALAPPDATA%\PELDRUN`; supports silent `/S`; uninstall keeps
  user data.

```powershell
node desktop/scripts/build-lite-installer.mjs            # uses env.json digest/url
node desktop/scripts/build-lite-installer.mjs --probe    # locate makensis only
```

**Signing: not yet wired (planned P4).** Artifacts are unsigned. Windows shows
SmartScreen; macOS Gatekeeper blocks quarantined apps until the user removes the
quarantine (see the end-user guide). Details in `docs/CODE_SIGNING.md`.

---

## 9. End-user guide

### Install and run

| OS | Steps |
| --- | --- |
| Windows | Run the installer (per-user, no admin needed). No console window. Exit via tray icon → **Exit**. |
| macOS | Open the `.dmg`, drag the app to Applications. **No tray yet**: to quit, use Activity Monitor (or run from a terminal and press Enter/Ctrl+C). |
| Linux | `.deb`: `sudo apt install ./peldrun_*.deb`. Or `.AppImage`: `chmod +x` then run. Exit via tray → Exit, or Ctrl+C/Enter in a terminal. |
| Docker (servers) | `docker compose up --build`, then open `http://127.0.0.1:3088`. |

Unsigned-artifact warnings:

- **Windows SmartScreen:** "More info" → "Run anyway".
- **macOS Gatekeeper:** if blocked, remove quarantine:
  `xattr -dr com.apple.quarantine /Applications/PELDRUN.app`

### First run

A browser-based **setup wizard** opens on genuine first run: it shows the bundled
components and lets the user keep the default storage location or choose another
(validated: absolute, outside the install tree, writable; cloud/network locations
warn). The choice is persisted and startup continues. The wizard is skipped when a
storage root is already configured or overridden by environment.

### Where data lives (`<userData>`)

| OS | Path |
| --- | --- |
| Windows | `%APPDATA%\PELDRUN` |
| macOS | `~/Library/Application Support/PELDRUN` |
| Linux | `$XDG_CONFIG_HOME/PELDRUN` or `~/.config/PELDRUN` |

```text
<userData>/
  launcher-settings.json      Saved storage/config locations (fixed location)
  peldrun-home/storage/       Chats, memory, databases (or PELDRUN_STORAGE_ROOT)
  peldrun-home/config/        User config incl. API keys saved from the UI
  logs/backend.log frontend.log        (+ previous run as .1)
  run/backend.port frontend.port status.json
  launcher.log launcher.log.1
  launcher.lock launcher.ipc.json      (IPC file exists only while running)
```

User data is **never** inside the install directory, so upgrades and uninstalls
never touch it.

### Launcher CLI commands

```powershell
peldrun-launcher --show-settings                 # print settings/storage/config paths
peldrun-launcher --set-storage-root <dir>        # save a new storage location (next launch)
peldrun-launcher --move-storage-root <dir>       # relocate data with SHA-256 verification
```

`--move-storage-root` refuses to run while PELDRUN is running, verifies every copied
file by hash, and leaves the old data in place until you confirm the app works.

### Second launch

Starting PELDRUN again does not start a second copy: the new process hands off to the
running instance over a loopback IPC channel and opens the browser on the active
session, then exits.

### Verifying downloads

Each release publishes `SHA256SUMS`. Verify before installing:

```powershell
Get-FileHash .\PELDRUN_<version>_x64-setup.exe -Algorithm SHA256
# compare against the matching line in SHA256SUMS
```

---

## 10. Security model

Full model: `docs/security.md`. Summary:

- **Three secrets** from the OS CSPRNG: a session token (cookie
  `HttpOnly; SameSite=Strict`, 24 h), a single-use bootstrap ticket (600 s TTL,
  exchanged for the cookie on first navigation), and an internal token shared between
  the proxy and the backend's injected ASGI guard.
- **Per-request check order:** allowed Host (else 421) → allowed Origin if present
  (else 403) → unsafe methods require an allowed Origin (else 403) → ticket path →
  session cookie (else 401).
- The backend guard is injected by the launcher at spawn time; it rejects any request
  without the internal token (including WebSocket). No file inside `backend/` is
  modified. The graceful-shutdown control path rides the same token check.
- Client-supplied `X-Forwarded-*` and `x-peldrun-*` headers are stripped; the session
  cookie never reaches the backend or frontend.
- Error and proxied responses carry hardening headers (`nosniff`, `no-referrer`,
  `frame-ancestors 'self'`, `no-store` on errors).

Documented residual risks: the internal frontend port is unguarded (serves the shell
only), no script-level CSP, backend CORS remains open (the proxy rejects cross-origin
requests before they reach it), and any process running as the same user is inside
the trust boundary.

---

## 11. Releasing a new version (full procedure)

### 11.1 Version model

- **Single source of truth: the repository-root `VERSION.json`** (decision D11).
  Its `version` must be strict semver (`0.0.0-rc1`, `1.2.3`, …).
- `stamp-version.mjs` stamps that version, one direction only (truth → derived), into:
  `desktop/package.json`, `frontend/package.json`,
  `desktop/launcher/Cargo.toml` (`[package]`), `desktop/launcher/Packager.toml`
  (top level), and the launcher's entry in `desktop/launcher/Cargo.lock`.
- **Component versions are hand-maintained metadata**, not the release version:
  `backend/omweb/VERSION.json .version` must equal
  `VERSION.json .components.omweb.version` (checked, never stamped).
- A release tag must be exactly `v<VERSION.json.version>`; the pipeline fails fast
  on any mismatch.
- **Prerelease semantics:** a version containing `-` (e.g. `-rc1`) is a prerelease:
  Windows ships **NSIS only** (WiX/MSI needs numeric x.y.z), and Docker images are
  tagged with the version but **not** `latest`. Stable versions get both Windows
  formats and the `latest` Docker tags.

### 11.2 Prepare the version bump

1. Edit `VERSION.json`: set `version` to the new value; optionally update
   `released_at`, `released_commit`, and append a `history` entry.
2. If component code changed, sync `components.*` in `VERSION.json` with the
   component files (e.g. `backend/omweb/VERSION.json`). The stamper checks this.
3. Stamp and verify:

```powershell
node desktop/scripts/stamp-version.mjs           # stamp all derived files
node desktop/scripts/stamp-version.mjs --check   # must exit 0 (no drift)
```

4. Run the local gates (Section 7) and commit everything:

```powershell
git add VERSION.json desktop frontend backend
git commit -m "release: 0.1.0-rc2"
git push
```

### 11.3 Trigger the release pipeline

**Option A — tag push (normal path):**

```powershell
git tag v0.1.0-rc2
git push origin v0.1.0-rc2
```

The tag must match `VERSION.json`. A tag push always publishes to a **draft** release.

**Option B — manual dispatch (no tag):**
GitHub → Actions → **Release** → *Run workflow* → branch `main`, tick **publish** to
upload to a draft (unticked keeps workflow artifacts only). With `gh`:

```powershell
gh workflow run release.yml --ref main -f publish=true
gh run watch
```

### 11.4 What the pipeline does (release.yml)

1. **prepare** (ubuntu): `stamp-version.mjs --check` + tag guard; creates the draft
   release once (so parallel jobs don't race).
2. **build ×5** (fail-fast off): `windows-2025` (win32-x64, nsis+wix),
   `macos-15` (darwin-arm64, dmg), `macos-15-intel` (darwin-x64, dmg),
   `ubuntu-24.04` (linux-x64, deb+appimage), `ubuntu-24.04-arm` (linux-arm64,
   deb+appimage). Each job:
   - `prepare-env` → `prepare-code` → `prepare-frontend` (the locked path only).
   - Publishes the platform's environment archive to an **immutable** `env-<id>`
     prerelease (dedup by id; never overwritten; the published SHA-256 is read back
     and cross-checked against GitHub's asset digest).
   - `cargo build --release`, then `cargo packager` (pinned 0.11.8). macOS falls back
     to `hdiutil -srcfolder` if `create-dmg` hits a detach timeout; AppImage
     permissions are fixed and retried.
   - `stage-packaged` + `smoke-packaged --tree` (Linux under Xvfb).
   - Windows: silent install/uninstall smoke of the full installer; builds the lite
     installer with the published digest and (when publishing) smoke-tests it too.
   - Uploads installers to the draft and keeps workflow artifacts (14 days).
3. **docker** (when publishing): builds and pushes
   `ghcr.io/<owner>/peldrun-backend` and `peldrun-frontend` (linux/amd64; `latest`
   only for stable versions).
4. **release**: collects all installers, computes `SHA256SUMS`, uploads it to the
   draft.

Signing is intentionally absent until P4; artifacts are unsigned and documented as
such.

### 11.5 Review and publish

Nothing is public until you press **Publish release** in the GitHub UI:

1. Open the draft release for the tag.
2. Download at least the Windows installer and one other platform; install and run
   them (first-run wizard → task → tray exit). Verify hashes against `SHA256SUMS`.
3. Edit the generated notes if needed, then **Publish release**.

### 11.6 Re-releases, hotfixes, rollback

- Environment archives are **immutable per env id** (tar+gzip is not byte-reproducible;
  re-uploading would break every lite installer that embeds the old digest). If you
  must rebuild, **bump the version** (which changes locks/env inputs as needed) and
  release again — never overwrite an existing `env-<id>` asset.
- Hotfix: bump patch version, repeat 11.2–11.5.
- Rollback for users: reinstall the previous version's installer; its `env-<id>`
  archive is still published. User data in `<userData>` is untouched by
  install/uninstall.

---

## 12. CI/CD pipelines reference

| Workflow | Trigger | What it does |
| --- | --- | --- |
| `ci.yml` | PRs, pushes to `main`, dispatch | `backend-smoke` (3 OSes), `frontend-build` (standalone), `lock-check` (uv regenerate + git diff), `docker-build`, `launcher` (clippy `-D warnings` + tests on 3 OSes + Linux tray Xvfb test), `storage-guard` (no beside-code state anchors) |
| `release.yml` | Tags `v*`, dispatch (`publish` input) | Full release pipeline (Section 11.4) |
| `security-e2e.yml` | Nightly 03:00 UTC + dispatch | Full packaged security gate on `windows-2025`: prepare → stage → `security-tests --packaged`; uploads service logs on failure |

macOS hosted runners can queue; a CI run whose macOS jobs are cancelled for lack of
capacity is an infrastructure event — re-run the failed jobs.

---

## 13. Troubleshooting

| Symptom | Check |
| --- | --- |
| "Cannot bind the public port 13088" | Another PELDRUN instance (possibly another user) or software holds the port |
| `401 Unauthorized` in the browser | Cookie expired or a different browser. Quit PELDRUN (tray Exit) and start again |
| "installation is incomplete" | `resources/env.json` missing: partial install or a non-`prepare-env` build |
| "Environment was built for X but this machine is Y" | Rebuild with `prepare-env.mjs` on the target platform |
| "Embedded Node reports … but the manifest pins …" | Stale `build/env`; re-run `prepare-env.mjs` |
| "backend exited before reporting its port" | `logs/backend.log` — usually a missing package or import error |
| "stopped unexpectedly" | The named service's log, then `launcher.log` |
| `lock-check` fails in CI | You changed `requirements.txt` without `npm run lock` |
| No tray on Linux | No graphical session (`DISPLAY`/`WAYLAND_DISPLAY`); use Ctrl+C/Enter |
| No tray on macOS | Expected today; quit via Activity Monitor or a terminal |

Diagnostics order: `launcher.log` → `logs/backend.log` / `logs/frontend.log` →
`run/status.json` (current stage).

---

## 14. Environment variables reference

### Runtime

| Variable | Effect |
| --- | --- |
| `PELDRUN_STORAGE_ROOT` | Storage location (default `<userData>/peldrun-home/storage`) |
| `PELDRUN_CONFIG_DIR` | Config location (default `<userData>/peldrun-home/config`) |
| `PELDRUN_RESOURCES_DIR` | Force a `resources/` dir (try a packaged tree without installing) |
| `PELDRUN_NO_BROWSER=1` | Don't open the browser (tests) |
| `PELDRUN_NO_SPLASH=1` | Suppress the splash/progress notice |
| `PELDRUN_SKIP_SETUP=1` | Skip the first-run wizard |
| `PELDRUN_TEST_SECRETS_FILE` | Write cookie + bootstrap URL to a file (**tests only; never set in installers**) |
| `PELDRUN_ALLOW_UNCONTAINED=1` | Allow running without process containment (development only) |

### Build time

| Variable | Effect |
| --- | --- |
| `PELDRUN_SKIP_BROWSERS=1` | Skip Chromium (fast local trials) |
| `PELDRUN_NO_ARCHIVE=1` | Skip the env `.tar.gz` archive |
| `PELDRUN_NO_TRIM=1` | Keep package test dirs in `site-packages` |
| `PELDRUN_ENV_URL_TEMPLATE` | Archive hosting URL, e.g. `…/releases/download/env-{id}/{file}` |
| `PELDRUN_PIP_INDEX_URL` | PyPI mirror |
| `PELDRUN_PIP_TIMEOUT_MS` | pip timeout ceiling (default 30 min) |
| `PELDRUN_ENV_SOURCE` / `PELDRUN_ENV_STRICT` | Package source (`pip` default); non-`pip` blocked in CI |
| `PELDRUN_STANDALONE=1` | Enable `output: "standalone"` for `next build` |
| `PELDRUN_BACKEND_URL` | Bake a backend origin into the frontend build (CI uses `http://127.0.0.1:18088`) |

---

## 15. Docker (servers)

```powershell
docker compose up --build     # then open http://127.0.0.1:3088
```

The backend has no authentication and open CORS, so compose binds the UI to
`127.0.0.1` only. Do not change it to `0.0.0.0` without an authenticating front.
Mounting `docker.sock` into the container is root-equivalent on the host. Images are
built in CI from `docker/backend.Dockerfile` and `docker/frontend.Dockerfile`
(**amd64 only** today).

---

## 16. Known limitations / roadmap

Tracked honestly; each item closes with evidence.

**Platform gaps**

- macOS: no tray / GUI exit yet (main-thread event-loop refactor planned); no native
  splash (browser progress page instead).
- Windows arm64: unsupported.
- Docker images: amd64 only.
- No real-device install/run gate on Linux/macOS yet (D8); CI smoke is not a substitute.

**Runtime robustness**

- A crashed service exits the whole app; automatic restart with backoff is planned.
- Unix: a force-killed launcher can orphan children (process groups only;
  PDEATHSIG/watchdog planned). Windows containment is complete (Job Object).
- The launcher trusts `env.json`'s `verified` flag at boot (no runtime re-hash);
  the lite installer verifies the archive digest at install time.

**Session UX**

- The bootstrap ticket is not re-issued on tray Open / second launch; after cookie
  expiry or in another browser you get 401 until restart. A multi-ticket recovery
  design is planned.

**Distribution**

- No code signing / notarization yet (P4): SmartScreen on Windows, Gatekeeper
  quarantine on macOS.
- No auto-update; upgrades are manual (data is preserved).
- Security matrix runs on Windows only; long SSE / WebSocket / agent-tool e2e is not
  automated yet.

**Housekeeping**

- License decision pending (root README says MIT; desktop manifests say Apache-2.0).
- Root README quick start still describes the Windows source-based dev flow.

---

## 17. Additional documents

| File | Content |
| --- | --- |
| `docs/security.md` | Local security model, tests, residual risks |
| `docs/CODE_SIGNING.md` | Per-OS signing requirements (planned P4) |
| `docs/desktop-audit/DECISIONS.md` | Architecture decisions D1–D11 |
| `docs/desktop-audit/GATE-2.md`, `GATE-3.md` | Windows launcher + security gate evidence |
| `docs/desktop-audit/RUNBOOK.md`, `inventory.*`, `DEPENDENCY-MAP.md` | Phase-1 audit (describes the former Electron system; historical only) |


لنظام macOS:
# 1. تحضير البيئة والكود (على جهاز Mac)
node desktop/scripts/prepare-env.mjs
node desktop/scripts/prepare-code.mjs
node desktop/scripts/prepare-frontend.mjs

# 2. بناء النواة بصيغة Release
cargo build --release --manifest-path desktop/launcher/Cargo.toml

# 3. توليد حزمة .dmg
node desktop/scripts/build-macos.mjs

لنظام Linux:
# 1. تحضير البيئة والكود (على جهاز Linux)
node desktop/scripts/prepare-env.mjs
node desktop/scripts/prepare-code.mjs
node desktop/scripts/prepare-frontend.mjs

# 2. بناء النواة بصيغة Release
cargo build --release --manifest-path desktop/launcher/Cargo.toml

# 3. توليد حزمة .AppImage (تأكد من تثبيت appimagetool)
node desktop/scripts/build-linux.mjs
