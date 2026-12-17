<!-- docs/desktop-audit/GATE-2.md -->
# PELDRUN Desktop — Gate 2: Rust Launcher Core + Node Runtime (D2)

Status: PASSED (Windows x64)
Date: 2026-12-17
Branch: main
Decision references: D1 (ports/origin), D2 (Node runtime), D5 (file disposition),
D7 (build Node version), D8 (verification order).

## Scope

Phase 2 closes when the Rust launcher runs a PACKAGED copy of the application,
independent of the development repository, using embedded Python and Node
runtimes, with no reliance on tools pre-installed on the user machine.

Exercised on Windows x64 (primary target per D8). Linux and macOS runtime
verification remain pending and are NOT claimed by this gate.

## Evidence (actual run, 2026-12-17)

| Requirement | Evidence | Result |
| --- | --- | --- |
| Packaged discovery (no repo) | `Mode: packaged`; resources auto-discovered next to the exe | PASS |
| Environment manifest, hash-verified | `Environment 656b75ea019607d6 (hash-verified)` | PASS |
| Embedded Python (no system Python) | `Python runtime: ...\resources\env\python/python.exe` | PASS |
| Embedded Node 22.24.0 (D2, no PATH) | `Node runtime v22.24.0 at ...\resources\env\node/node.exe` | PASS |
| Node staged + SHA256 verified at build | `node: staged node/node.exe (v22.24.0)`; pin from nodejs.org SHASUMS256.txt | PASS |
| Backend deps hash-pinned | `pip: 145 pinned packages` via `--require-hashes` | PASS |
| Backend dynamic loopback port | `Backend internal port: 62697`; healthy after 20.0s | PASS |
| Frontend standalone dynamic port | `Frontend internal port: 62786`; ready after 32.0s | PASS |
| Stable public origin + reverse proxy | `http://127.0.0.1:13088`; proxy verified with session cookie | PASS |
| Clean build (no warnings) | `cargo clippy --all-targets -- -D warnings` clean | PASS |
| Unit tests | `cargo test` 3 passed / 0 failed | PASS |
| Gallery proxy base (launcher-injected) | gallery renders via PELDRUN_PROXY_BASE=http://127.0.0.1:13088 | PASS |
| Cross-platform CI (build + lint + unit tests) | CI: Rust launcher jobs green on ubuntu-24.04 / windows-2025 / macos-15 | PASS |

## What changed to reach this gate

- launcher/src/paths.rs (new): dev vs packaged resource discovery; manifest-driven layout.
- launcher/src/runtime.rs (new): interpreter resolution from env.json; packaged mode never uses PATH.
- launcher/src/main.rs: manifest-driven runtimes; PELDRUN_PROXY_BASE injection; state/logs in
  user data (packaged); job containment fatal by default.
- scripts/lib/node-runtime.mjs (new): download + SHA256-verify + stage pinned Node.
- scripts/prepare-env.mjs: Node staged into env; env id includes Node version + sha256;
  env.json carries node / nodeVersion / nodeSha256.
- scripts/stage-packaged.mjs (new): assemble resources/{backend,config,frontend,env}+env.json+exe.
- env-config.json: nodeDist pins (official SHA256 per platform); envRevision 2.

## Reproduction

```powershell
cd desktop\launcher
cargo clippy --all-targets -- -D warnings
cargo test
cd ..
node scripts/prepare-env.mjs
node scripts/prepare-code.mjs
node scripts/prepare-frontend.mjs
node scripts/stage-packaged.mjs
& "desktop\build\packaged\peldrun-launcher.exe"
```

## Known limitations / deferred (not Phase 2 blockers)

- D6 writable backend copy in user data: the gate runs from a writable folder. Read-only
  install dirs (Phase 5 installers) need the user-data working copy.
- Phase 4 UX: the launcher still uses a terminal ("Press Enter to stop"). Native splash /
  tray / icons are Phase 4.
- Linux / macOS runtime verification: pending (D8). Cross-platform compilation is covered
  by CI; real install/run gates follow.
- Secret rotation (D6): prepare-code blanks api_key values in the bundled config; the
  repository still contains them and they must be rotated before release.
- Pre-existing backend SyntaxWarning in omweb/automation/ports/event_intake.py is a backend
  issue, out of scope for the desktop layer.

## Next

- WP4: CI — cargo check/clippy/test for the launcher on Windows/Linux/macOS.
- Phase 3 stabilization: repeatable security tests; extend to Linux/macOS.
- Phase 4: native UX. Phase 5: native installers + Electron cutover (D3).
