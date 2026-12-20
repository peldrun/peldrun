// desktop/scripts/security-tests.mjs
// Repeatable Phase 3 security gate against a live launcher (local session model).
//
// Spawns its OWN launcher instance with the explicit test hooks:
//   PELDRUN_NO_BROWSER=1          keep the one-time ticket unconsumed
//   PELDRUN_TEST_SECRETS_FILE=... session cookie + bootstrap URL for the harness
//
// Requirements:
//   - No other PELDRUN instance may be running (single-instance guard).
//   - The launcher binary must be built (cargo build), and for --packaged the
//     staged tree must exist (node desktop/scripts/stage-packaged.mjs).
//
// Usage:
//   node desktop/scripts/security-tests.mjs              dev binary
//   node desktop/scripts/security-tests.mjs --packaged   staged packaged tree
//
// Coverage: Host allowlist (421), Origin/CSRF (403), missing cookie (401),
// one-time bootstrap ticket (403/405/302+Set-Cookie/reuse-403), cookie-auth
// positive paths, response hardening on errors and proxied replies, the
// backend internal guard (direct 403), and graceful shutdown with child
// containment (all ports released). SSE/WebSocket remain covered by the
// recorded manual gate and a later end-to-end job (they need a real run).

import { spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const IS_WIN = process.platform === "win32";
const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const DESKTOP = path.join(ROOT, "desktop");
const PUBLIC_PORT = 13088;
const ORIGIN = `http://127.0.0.1:${PUBLIC_PORT}`;
const STARTUP_MS = Number(process.env.PELDRUN_TEST_STARTUP_MS || 240000);

const args = process.argv.slice(2);
const PACKAGED = args.includes("--packaged");
const exeName = IS_WIN ? "peldrun-launcher.exe" : "peldrun-launcher";
const EXE = PACKAGED
  ? path.join(DESKTOP, "build", "packaged", exeName)
  : path.join(DESKTOP, "launcher", "target", "debug", exeName);

if (!fs.existsSync(EXE)) {
  console.error(`[security-tests] launcher binary not found: ${EXE}`);
  console.error(PACKAGED ? "  run: node desktop/scripts/stage-packaged.mjs" : "  run: cargo build --manifest-path desktop/launcher/Cargo.toml");
  process.exit(1);
}

function httpRequest(opts, timeoutMs = 15000) {
  return new Promise((resolve, reject) => {
    const method = opts.method || "GET";
    const headers = {
      Connection: "close",
      ...(method !== "GET" && method !== "HEAD" ? { "Content-Length": "0" } : {}),
      ...(opts.headers || {}),
    };
    const req = http.request(
      { host: "127.0.0.1", port: opts.port || PUBLIC_PORT, method, path: opts.path || "/", headers },
      (res) => {
        const chunks = [];
        res.on("data", (c) => chunks.push(c));
        res.on("end", () =>
          resolve({ status: res.statusCode, headers: res.headers, body: Buffer.concat(chunks).toString("utf8") })
        );
      }
    );
    req.on("error", reject);
    req.setTimeout(timeoutMs, () => req.destroy(new Error("request timeout")));
    req.end();
  });
}

// Mark an error as fatal so until() stops immediately instead of retrying.
function fatal(msg) {
  const e = new Error(msg);
  e.fatal = true;
  return e;
}

async function until(fn, timeoutMs, stepMs = 500) {
  const start = Date.now();
  let lastErr = null;
  while (Date.now() - start < timeoutMs) {
    try {
      const v = await fn();
      if (v) return v;
    } catch (e) {
      if (e && e.fatal) throw e;
      lastErr = e;
    }
    await new Promise((r) => setTimeout(r, stepMs));
  }
  throw new Error(`condition not met within ${timeoutMs}ms${lastErr ? ` (last error: ${lastErr.message})` : ""}`);
}

function portRefused(port) {
  return new Promise((resolve) => {
    const s = net.connect({ host: "127.0.0.1", port });
    s.once("connect", () => { s.destroy(); resolve(false); });
    s.once("error", () => resolve(true));
    s.setTimeout(2000, () => { s.destroy(); resolve(false); });
  });
}

const results = [];
async function check(name, fn) {
  try {
    await fn();
    results.push({ name, ok: true });
    console.log(`[PASS] ${name}`);
  } catch (e) {
    results.push({ name, ok: false, detail: e.message });
    console.log(`[FAIL] ${name} — ${e.message}`);
  }
}
function assert(cond, msg) {
  if (!cond) throw new Error(msg);
}

const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "peldrun-sec-"));
const secretsFile = path.join(tmpDir, "secrets.json");
let child = null;
let exited = null;
let stdoutAll = "";
let backendPort = 0;

// Ctrl+C must not orphan the spawned launcher or leave secrets on disk.
process.on("SIGINT", () => {
  if (child && exited === null) child.kill();
  fs.rmSync(tmpDir, { recursive: true, force: true });
  process.exit(130);
});

try {
  console.log(`[security-tests] spawning ${PACKAGED ? "packaged" : "dev"} launcher ...`);
  child = spawn(EXE, [], {
    cwd: ROOT,
    env: {
      ...process.env,
      PELDRUN_NO_BROWSER: "1",
      PELDRUN_NO_SPLASH: "1",
      PELDRUN_TEST_SECRETS_FILE: secretsFile,
    },
    stdio: ["pipe", "pipe", "pipe"],
  });
  child.stdout.on("data", (d) => {
    stdoutAll += d.toString();
    const m = stdoutAll.match(/Backend internal port: (\d+)/);
    if (m) backendPort = Number(m[1]);
  });
  child.stderr.on("data", (d) => { stdoutAll += d.toString(); });
  child.on("exit", (code) => { exited = code === null ? -1 : code; });

  const guardEarlyExit = () => {
    if (exited !== null) {
      throw fatal(`launcher exited early (code ${exited}). Output tail:\n${stdoutAll.slice(-2000)}`);
    }
  };

  const secrets = await until(() => {
    guardEarlyExit();
    if (!fs.existsSync(secretsFile)) {
      // A launcher that is fully up but never wrote the secrets file is a
      // stale binary built before the test hooks existed. Fail fast with
      // the exact remedy instead of waiting out the whole startup budget.
      if (stdoutAll.includes("PELDRUN is running at")) {
        throw fatal(
          "launcher is up but wrote no secrets file: stale binary (predates the test hooks). " +
            "Run cargo build, and for --packaged re-run desktop/scripts/stage-packaged.mjs."
        );
      }
      return null;
    }
    return JSON.parse(fs.readFileSync(secretsFile, "utf8"));
  }, STARTUP_MS);
  fs.rmSync(secretsFile, { force: true }); // secrets consumed; do not linger on disk

  await until(async () => {
    guardEarlyExit();
    const r = await httpRequest({}, 3000);
    return r.status === 401 ? r : null;
  }, STARTUP_MS);
  await until(() => { guardEarlyExit(); return backendPort > 0; }, STARTUP_MS);
  // The proxy now answers during boot (progress page / 503 for API), so the
  // matrix must wait until the launcher reports fully running before probing
  // the proxied positive paths.
  await until(() => { guardEarlyExit(); return stdoutAll.includes("PELDRUN is running at"); }, STARTUP_MS);
  console.log(`[security-tests] launcher ready (backend internal port ${backendPort}). Running matrix ...`);

  const cookie = secrets.cookie_header;
  const ticket = new URL(secrets.bootstrap_url).searchParams.get("ticket");
  const goodHost = { Host: `127.0.0.1:${PUBLIC_PORT}` };

  await check("no-cookie GET / -> 401", async () => {
    const r = await httpRequest({ headers: goodHost });
    assert(r.status === 401, `expected 401, got ${r.status}`);
  });

  await check("error responses hardened (nosniff/no-referrer/frame-ancestors/no-store)", async () => {
    const r = await httpRequest({ headers: goodHost });
    assert(r.headers["x-content-type-options"] === "nosniff", "missing nosniff");
    assert(r.headers["referrer-policy"] === "no-referrer", "missing no-referrer");
    assert(String(r.headers["content-security-policy"] || "").includes("frame-ancestors 'self'"), "missing frame-ancestors");
    assert(r.headers["cache-control"] === "no-store", "missing no-store");
  });

  await check("foreign Host -> 421 (DNS rebinding)", async () => {
    const r = await httpRequest({ headers: { Host: "evil.example" } });
    assert(r.status === 421, `expected 421, got ${r.status}`);
  });

  await check("foreign Origin on GET -> 403", async () => {
    const r = await httpRequest({ headers: { ...goodHost, Origin: "http://evil.example" } });
    assert(r.status === 403, `expected 403, got ${r.status}`);
  });

  await check("POST without Origin -> 403 (CSRF)", async () => {
    const r = await httpRequest({ method: "POST", path: "/api/health", headers: goodHost });
    assert(r.status === 403, `expected 403, got ${r.status}`);
  });

  await check("POST with foreign Origin -> 403 (CSRF)", async () => {
    const r = await httpRequest({ method: "POST", path: "/api/health", headers: { ...goodHost, Origin: "http://evil.example" } });
    assert(r.status === 403, `expected 403, got ${r.status}`);
  });

  await check("bootstrap wrong ticket -> 403", async () => {
    const r = await httpRequest({ path: "/__peldrun_bootstrap?ticket=deadbeef", headers: goodHost });
    assert(r.status === 403, `expected 403, got ${r.status}`);
  });

  await check("bootstrap POST with allowed Origin -> 405", async () => {
    const r = await httpRequest({ method: "POST", path: `/__peldrun_bootstrap?ticket=${ticket}`, headers: { ...goodHost, Origin: ORIGIN } });
    assert(r.status === 405, `expected 405, got ${r.status}`);
  });

  await check("bootstrap valid ticket -> 302 + secure cookie", async () => {
    const r = await httpRequest({ path: `/__peldrun_bootstrap?ticket=${ticket}`, headers: goodHost });
    assert(r.status === 302, `expected 302, got ${r.status}`);
    assert(r.headers.location === "/", `expected Location /, got ${r.headers.location}`);
    const sc = (r.headers["set-cookie"] || []).join(";");
    assert(sc.includes("__peldrun_session="), "missing session cookie");
    assert(sc.includes("HttpOnly"), "missing HttpOnly");
    assert(sc.includes("SameSite=Strict"), "missing SameSite=Strict");
    assert(sc.includes("Path=/"), "missing Path=/");
  });

  await check("bootstrap ticket reuse -> 403 (single use)", async () => {
    const r = await httpRequest({ path: `/__peldrun_bootstrap?ticket=${ticket}`, headers: goodHost });
    assert(r.status === 403, `expected 403, got ${r.status}`);
  });

  await check("GET / with session cookie -> 200", async () => {
    const r = await httpRequest({ headers: { ...goodHost, Cookie: cookie } });
    assert(r.status === 200, `expected 200, got ${r.status}`);
  });

  await check("GET /api/health with cookie -> 200 ok + hardened", async () => {
    const r = await httpRequest({ path: "/api/health", headers: { ...goodHost, Cookie: cookie } });
    assert(r.status === 200, `expected 200, got ${r.status}`);
    assert(r.body.includes('"ok"'), `unexpected body: ${r.body.slice(0, 120)}`);
    assert(r.headers["x-content-type-options"] === "nosniff", "missing nosniff on proxied response");
  });

  await check("POST /api/health with cookie + allowed Origin reaches backend (405)", async () => {
    const r = await httpRequest({ method: "POST", path: "/api/health", headers: { ...goodHost, Origin: ORIGIN, Cookie: cookie } });
    assert(r.status === 405, `expected 405 from backend, got ${r.status}`);
  });

  await check("direct backend without internal token -> 403 (D6 guard)", async () => {
    const r = await httpRequest({ port: backendPort, path: "/api/health" });
    assert(r.status === 403, `expected 403, got ${r.status}`);
    assert(r.body.includes("internal guard"), `unexpected body: ${r.body.slice(0, 120)}`);
  });

  await check("direct backend with wrong internal token -> 403", async () => {
    const r = await httpRequest({ port: backendPort, path: "/api/health", headers: { "x-peldrun-internal": "wrong" } });
    assert(r.status === 403, `expected 403, got ${r.status}`);
  });

  await check("graceful shutdown releases every port (containment)", async () => {
    child.stdin.write("\n");
    await until(() => exited !== null, 20000);
    assert(exited === 0, `launcher exit code ${exited}, expected 0`);
    await until(() => portRefused(PUBLIC_PORT), 15000);
    await until(() => portRefused(backendPort), 15000);
  });
} catch (e) {
  results.push({ name: "harness", ok: false, detail: e.message });
  console.error(`[FAIL] harness — ${e.message}`);
} finally {
  if (child && exited === null) {
    child.kill();
  }
  fs.rmSync(tmpDir, { recursive: true, force: true });
}

const failed = results.filter((r) => !r.ok);
console.log("");
console.log(`[security-tests] ${results.length - failed.length}/${results.length} passed`);
if (failed.length) {
  console.error("[security-tests] SECURITY GATE FAILED");
  process.exit(1);
}
console.log("[security-tests] SECURITY GATE PASSED");
