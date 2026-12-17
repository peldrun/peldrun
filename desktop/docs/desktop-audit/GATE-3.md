<!-- docs/desktop-audit/GATE-3.md -->
# PELDRUN Desktop — Gate 3: Repeatable Local Security Tests

Status: PASSED (Windows x64 — development AND packaged modes)
Date: 2026-12-17
Branch: main
Decision references: D1-C (proxy is the single enforcement point), D6 (backend guard), D8.

## Harness

`desktop/scripts/security-tests.mjs` spawns its OWN launcher instance, runs the
full matrix over real HTTP, then stops it gracefully and asserts every port is
released (child containment). It fails fast on a stale binary and cleans up on
Ctrl+C.

Test hooks (explicit opt-in; NEVER set by installers):
- `PELDRUN_NO_BROWSER=1` — keep the one-time ticket unconsumed for the harness.
- `PELDRUN_TEST_SECRETS_FILE=<path>` — session cookie + bootstrap URL handed to
  the harness through a local file, deleted immediately after reading.

Threat-model note: the hooks are a deliberate, opt-in secret-at-rest tradeoff
for testing. The remote threat model is unchanged — a remote page cannot read
local files, and the secrets never appear in logs or URLs served to browsers.

## Matrix (16 checks — PASS in both modes)

| # | Check | Expected | dev | packaged |
| --- | --- | --- | --- | --- |
| 1 | GET / without cookie | 401 | PASS | PASS |
| 2 | Error responses hardened | nosniff / no-referrer / frame-ancestors 'self' / no-store | PASS | PASS |
| 3 | Foreign Host (DNS rebinding) | 421 | PASS | PASS |
| 4 | Foreign Origin on GET | 403 | PASS | PASS |
| 5 | POST without Origin (CSRF) | 403 | PASS | PASS |
| 6 | POST with foreign Origin (CSRF) | 403 | PASS | PASS |
| 7 | Bootstrap wrong ticket | 403 | PASS | PASS |
| 8 | Bootstrap POST with allowed Origin | 405 | PASS | PASS |
| 9 | Bootstrap valid ticket | 302 + Location / + HttpOnly + SameSite=Strict + Path=/ | PASS | PASS |
| 10 | Bootstrap ticket reuse | 403 (single use) | PASS | PASS |
| 11 | GET / with session cookie | 200 | PASS | PASS |
| 12 | GET /api/health with cookie | 200 "ok" + hardened | PASS | PASS |
| 13 | POST /api/health cookie + allowed Origin | 405 from backend (auth passed, guard passed) | PASS | PASS |
| 14 | Direct backend, no internal token | 403 (D6 guard) | PASS | PASS |
| 15 | Direct backend, wrong internal token | 403 | PASS | PASS |
| 16 | Graceful shutdown | exit 0 + public and backend ports released | PASS | PASS |

## Reproduction

```powershell
cd desktop\launcher
cargo build
cd ..\..
node desktop/scripts/security-tests.mjs
node desktop/scripts/stage-packaged.mjs
node desktop/scripts/security-tests.mjs --packaged
```

## Coverage limits (tracked, not blockers)

- SSE / WebSocket long-lived streams and real agent flows: covered by the
  recorded manual gate; an authenticated end-to-end run test follows in Phase 6.
- Linux / macOS execution: pending per D8. `.github/workflows/security-e2e.yml`
  starts with windows-2025 and extends after each platform's runtime gate.
- Session-cookie stripping toward upstreams is enforced in write_request_head
  (code-verified); an external assertion needs a backend echo endpoint later.
