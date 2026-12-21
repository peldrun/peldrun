#!/usr/bin/env node
// desktop/scripts/smoke-packaged.mjs
/**
 * Packaged-app smoke gate (P0). Runs the REAL packaged launcher, never the dev
 * checkout, and never uses test secrets:
 *
 *   --tree <dir>        smoke a staged packaged tree (stage-packaged.mjs output
 *                       or an installed directory): boot -> status.json running
 *                       -> security negative matrix -> stop -> no orphans.
 *   --installer <exe>   Windows only: silent NSIS install -> verify Add/Remove
 *                       Programs entry + version -> smoke the installed tree ->
 *                       silent uninstall -> verify removal.
 *   --timeout <sec>     boot timeout (default 300).
 *   --keep              keep the temporary user-data dir on success too.
 *
 * Isolation: the launcher resolves user data from APPDATA (Windows), HOME
 * (macOS) or XDG_CONFIG_HOME (Linux). We point those at a fresh temp dir for
 * the child process only, so the smoke never touches real user state.
 *
 * Positive-path proof without secrets: the launcher itself runs
 * proxy::verify_public_routes with the session cookie before reporting
 * "running", so phase=running already proves authenticated / and /api/health.
 * The probes below assert the negative gates (421/403/405/401) from
 * security.rs, in their exact evaluation order.
 *
 * Exit codes: 0 = pass, 1 = any failure (logs are tailed on failure).
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import http from "node:http";
import net from "node:net";
import { spawn, spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const IS_WIN = process.platform === "win32";
const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const EXE_NAME = IS_WIN ? "peldrun-launcher.exe" : "peldrun-launcher";
const PUBLIC_PORT = 13088; // must match main.rs PUBLIC_PORT
const COOKIE_NAME = "__peldrun_session"; // must match security.rs
const BOOTSTRAP_PATH = "/__peldrun_bootstrap"; // must match security.rs
const ALLOWED_ORIGIN = `http://127.0.0.1:${PUBLIC_PORT}`;

function log(msg) {
  console.log(`[smoke-packaged] ${msg}`);
}
function fail(msg) {
  console.error(`[smoke-packaged] ERROR: ${msg}`);
  process.exit(1);
}
function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}
function requireFile(p, hint) {
  if (!fs.existsSync(p)) fail(`missing ${p}${hint ? `\n  ${hint}` : ""}`);
}
function tail(file, lines = 40) {
  try {
    const text = fs.readFileSync(file, "utf8");
    const parts = text.split(/\r?\n/);
    return parts.slice(Math.max(0, parts.length - lines)).join("\n");
  } catch {
    return "(not readable)";
  }
}

// --- CLI ----------------------------------------------------------------------

const argv = process.argv.slice(2);
let tree = null;
let installer = null;
let timeoutSec = 300;
let keep = false;
for (let i = 0; i < argv.length; i++) {
  const a = argv[i];
  if (a === "--tree") {
    tree = argv[++i];
    if (!tree) fail("--tree requires a directory");
  } else if (a === "--installer") {
    installer = argv[++i];
    if (!installer) fail("--installer requires a path");
  } else if (a === "--timeout") {
    timeoutSec = Number(argv[++i]);
    if (!Number.isFinite(timeoutSec) || timeoutSec <= 0) fail("--timeout requires positive seconds");
  } else if (a === "--keep") {
    keep = true;
  } else {
    fail(`unknown argument: ${a}`);
  }
}
if ((tree ? 1 : 0) + (installer ? 1 : 0) !== 1) {
  fail("usage: node desktop/scripts/smoke-packaged.mjs --tree <dir> | --installer <exe> [--timeout <sec>] [--keep]");
}

// --- HTTP probes (node:http allows explicit Host; fetch/undici does not) --------

function httpProbe({ method = "GET", path: p = "/", headers = {} }) {
  return new Promise((resolve, reject) => {
    const req = http.request(
      { host: "127.0.0.1", port: PUBLIC_PORT, method, path: p, headers: { Connection: "close", ...headers } },
      (res) => {
        res.resume();
        resolve(res.statusCode);
      }
    );
    req.on("error", reject);
    req.setTimeout(10000, () => req.destroy(new Error("probe timeout")));
    req.end();
  });
}

// One raw request with NO Host header at all (security.rs must answer 421).
function rawNoHostProbe() {
  return new Promise((resolve, reject) => {
    const sock = net.connect(PUBLIC_PORT, "127.0.0.1", () => {
      sock.write("GET / HTTP/1.1\r\nConnection: close\r\n\r\n");
    });
    let buf = "";
    sock.on("data", (d) => {
      buf += d.toString("utf8");
      const line = buf.split("\r\n")[0];
      if (line) {
        sock.destroy();
        resolve(Number(line.split(" ")[1]));
      }
    });
    sock.on("error", reject);
    sock.setTimeout(10000, () => sock.destroy(new Error("raw probe timeout")));
  });
}

function portBusy() {
  return new Promise((resolve) => {
    const s = net.connect(PUBLIC_PORT, "127.0.0.1");
    s.once("connect", () => {
      s.destroy();
      resolve(true);
    });
    s.once("error", () => resolve(false));
    s.setTimeout(2000, () => {
      s.destroy();
      resolve(false);
    });
  });
}

// --- Security negative matrix (order mirrors security.rs Session::check) --------

async function runProbes() {
  const cases = [
    ["GET / without cookie -> 401", () => httpProbe({ path: "/" }), 401],
    ["GET /api/health without cookie -> 401", () => httpProbe({ path: "/api/health" }), 401],
    ["GET / with foreign Host -> 421", () => httpProbe({ path: "/", headers: { Host: "evil.example" } }), 421],
    ["GET / without Host header -> 421", () => rawNoHostProbe(), 421],
    ["GET / with foreign Origin -> 403", () => httpProbe({ path: "/", headers: { Origin: "http://evil.example" } }), 403],
    ["POST /api/config without Origin -> 403", () => httpProbe({ method: "POST", path: "/api/config" }), 403],
    [
      "POST /api/config with allowed Origin but no cookie -> 401",
      () => httpProbe({ method: "POST", path: "/api/config", headers: { Origin: ALLOWED_ORIGIN } }),
      401,
    ],
    [
      "GET bootstrap with wrong ticket -> 403",
      () => httpProbe({ path: `${BOOTSTRAP_PATH}?ticket=${"0".repeat(64)}` }),
      403,
    ],
    ["GET bootstrap without ticket -> 403", () => httpProbe({ path: BOOTSTRAP_PATH }), 403],
    [
      "POST bootstrap with allowed Origin -> 405",
      () => httpProbe({ method: "POST", path: `${BOOTSTRAP_PATH}?ticket=x`, headers: { Origin: ALLOWED_ORIGIN } }),
      405,
    ],
    [
      "GET / with wrong cookie value -> 401",
      () => httpProbe({ path: "/", headers: { Cookie: `${COOKIE_NAME}=wrong` } }),
      401,
    ],
    [
      "GET / via localhost authority without cookie -> 401",
      () => httpProbe({ path: "/", headers: { Host: `localhost:${PUBLIC_PORT}` } }),
      401,
    ],
  ];
  for (const [name, fn, expected] of cases) {
    const got = await fn();
    if (got !== expected) throw new Error(`security probe failed: ${name} (got ${got})`);
    log(`  ok: ${name}`);
  }
}

// --- Lifecycle helpers ----------------------------------------------------------

function waitExit(child, ms) {
  return new Promise((resolve) => {
    if (child.exitCode !== null || child.signalCode !== null) return resolve(true);
    const timer = setTimeout(() => {
      child.off("exit", onExit);
      resolve(false);
    }, ms);
    const onExit = () => {
      clearTimeout(timer);
      resolve(true);
    };
    child.once("exit", onExit);
  });
}

async function waitRunning(statusPath, child, timeoutMs) {
  const t0 = Date.now();
  let lastStage = "";
  let exited = null;
  child.once("exit", (code, signal) => {
    exited = { code, signal };
  });
  while (Date.now() - t0 < timeoutMs) {
    if (exited) {
      throw new Error(
        `launcher exited before becoming ready (code=${exited.code} signal=${exited.signal}). ` +
          "Another PELDRUN instance may be running, or startup failed."
      );
    }
    let st = null;
    try {
      st = JSON.parse(fs.readFileSync(statusPath, "utf8"));
    } catch {
      /* not written yet */
    }
    if (st) {
      const stage = `${st.phase}/${st.stage || ""}`;
      if (stage !== lastStage) {
        log(`status: ${st.phase}${st.stage ? ` / ${st.stage}` : ""} (${st.percent ?? "?"}%)`);
        lastStage = stage;
      }
      if (st.phase === "running") return st;
      if (st.phase === "error") throw new Error(`launcher reported error: ${st.detail || "(no detail)"}`);
    }
    await sleep(500);
  }
  throw new Error(`launcher did not become ready within ${timeoutMs / 1000}s`);
}

async function stopLauncher(child) {
  if (IS_WIN) {
    // P0: forced stop is the known Windows path (graceful shutdown lands in P1).
    spawnSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], { stdio: "ignore" });
    await waitExit(child, 15000);
    return { graceful: false };
  }
  child.kill("SIGINT");
  let stopped = await waitExit(child, 15000);
  if (!stopped) {
    child.kill("SIGTERM");
    stopped = await waitExit(child, 5000);
  }
  if (!stopped) {
    child.kill("SIGKILL");
    await waitExit(child, 5000);
  }
  return { graceful: stopped && child.exitCode === 0 };
}

function findOrphans(root) {
  const norm = path.resolve(root);
  if (process.platform === "linux") {
    const out = [];
    for (const e of fs.readdirSync("/proc")) {
      if (!/^\d+$/.test(e)) continue;
      try {
        const exe = fs.readlinkSync(`/proc/${e}/exe`);
        if (exe === norm || exe.startsWith(norm + path.sep)) out.push({ pid: Number(e), exe });
      } catch {
        /* gone or not ours */
      }
    }
    return out;
  }
  if (process.platform === "darwin") {
    const r = spawnSync("pgrep", ["-f", norm], { encoding: "utf8" });
    return (r.stdout || "")
      .split(/\s+/)
      .filter(Boolean)
      .map(Number)
      .filter((pid) => pid !== process.pid)
      .map((pid) => ({ pid, exe: "(cmdline match)" }));
  }
  if (IS_WIN) {
    const esc = norm.replace(/'/g, "''");
    const ps =
      `Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -and ($_.ExecutablePath -like '${esc}\\*') } ` +
      `| Select-Object ProcessId, Name, ExecutablePath | ConvertTo-Json -Compress`;
    const r = spawnSync("powershell", ["-NoProfile", "-Command", ps], { encoding: "utf8" });
    if (!r.stdout || !r.stdout.trim()) return [];
    let j;
    try {
      j = JSON.parse(r.stdout);
    } catch {
      return [];
    }
    const arr = Array.isArray(j) ? j : [j];
    return arr.map((x) => ({ pid: x.ProcessId, exe: x.ExecutablePath || x.Name }));
  }
  return [];
}

async function assertNoOrphans(root) {
  for (let attempt = 0; attempt < 5; attempt++) {
    const found = findOrphans(root);
    if (found.length === 0) {
      log("  ok: no orphan processes under the packaged tree");
      return;
    }
    if (attempt === 4) {
      throw new Error(`orphan processes remain: ${JSON.stringify(found)}`);
    }
    await sleep(1000);
  }
}

function dumpLogs(userData, launcherLog) {
  console.error(`[smoke-packaged] --- launcher stdout (tail) ---\n${tail(launcherLog)}`);
  const logDir = path.join(userData, "logs");
  try {
    for (const name of fs.readdirSync(logDir)) {
      if (name.endsWith(".log")) {
        console.error(`[smoke-packaged] --- ${name} (tail) ---\n${tail(path.join(logDir, name))}`);
      }
    }
  } catch {
    /* no logs yet */
  }
}

// --- Tree smoke -----------------------------------------------------------------

async function smokeTree(root, opts) {
  root = path.resolve(root);
  const exe = path.join(root, EXE_NAME);
  requireFile(exe, "stage it: node desktop/scripts/stage-packaged.mjs --release");
  requireFile(path.join(root, "resources", "backend", "omweb", "main.py"), "run prepare-code.mjs + stage-packaged.mjs");
  requireFile(path.join(root, "resources", "config", "config.toml"), "run prepare-code.mjs + stage-packaged.mjs");
  requireFile(path.join(root, "resources", "frontend", "server.js"), "run prepare-frontend.mjs + stage-packaged.mjs");
  requireFile(path.join(root, "resources", "env.json"), "run prepare-env.mjs + stage-packaged.mjs");

  if (await portBusy()) {
    fail(`127.0.0.1:${PUBLIC_PORT} is already in use - stop the running PELDRUN first`);
  }

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "peldrun-smoke-"));
  const env = { ...process.env, PELDRUN_NO_BROWSER: "1" };
  // Never run the packaged smoke with test hooks or overrides that bypass discovery.
  delete env.PELDRUN_TEST_SECRETS_FILE;
  delete env.PELDRUN_RESOURCES_DIR;
  delete env.PELDRUN_STORAGE_ROOT;

  let userData;
  if (IS_WIN) {
    const appdata = path.join(tmp, "appdata");
    fs.mkdirSync(appdata, { recursive: true });
    env.APPDATA = appdata;
    userData = path.join(appdata, "PELDRUN");
  } else if (process.platform === "darwin") {
    const home = path.join(tmp, "home");
    fs.mkdirSync(home, { recursive: true });
    env.HOME = home;
    userData = path.join(home, "Library", "Application Support", "PELDRUN");
  } else {
    const cfg = path.join(tmp, "config");
    fs.mkdirSync(cfg, { recursive: true });
    env.XDG_CONFIG_HOME = cfg;
    userData = path.join(cfg, "PELDRUN");
  }
  const statusPath = path.join(userData, "run", "status.json");
  const launcherLog = path.join(tmp, "launcher-stdout.log");
  const out = fs.openSync(launcherLog, "a");

  log(`launching ${exe}`);
  log(`isolated user data: ${userData}`);
  const child = spawn(exe, [], { cwd: root, env, stdio: ["ignore", out, out], windowsHide: true });

  try {
    await waitRunning(statusPath, child, opts.timeoutMs);
    log("launcher is running; probing security gates (no secrets)");
    await runProbes();
    const { graceful } = await stopLauncher(child);
    if (!IS_WIN) {
      let st = null;
      try {
        st = JSON.parse(fs.readFileSync(statusPath, "utf8"));
      } catch {
        /* best effort */
      }
      if (graceful && st && st.phase === "stopped") {
        log("  ok: status.json reports stopped after graceful shutdown");
      } else if (graceful) {
        log("  warn: graceful exit but status.json did not report stopped");
      }
    }
    await assertNoOrphans(root);
    log(`PASS: packaged tree smoke (${root})`);
  } catch (e) {
    dumpLogs(userData, launcherLog);
    await stopLauncher(child);
    fail(`${e.message}\n  temp dir kept for inspection: ${tmp}`);
  } finally {
    fs.closeSync(out);
  }
  if (!opts.keep) fs.rmSync(tmp, { recursive: true, force: true });
  else log(`kept temp dir: ${tmp}`);
}

// --- Windows installer smoke ------------------------------------------------------

function findUninstallEntries() {
  const ps =
    `$keys = 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*',` +
    `'HKLM:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*',` +
    `'HKLM:\\Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*';` +
    `Get-ItemProperty $keys -ErrorAction SilentlyContinue | Where-Object { $_.DisplayName -like 'PELDRUN*' } ` +
    `| Select-Object DisplayName, DisplayVersion, InstallLocation, UninstallString | ConvertTo-Json -Compress`;
  const r = spawnSync("powershell", ["-NoProfile", "-Command", ps], { encoding: "utf8" });
  if (!r.stdout || !r.stdout.trim()) return [];
  let j;
  try {
    j = JSON.parse(r.stdout);
  } catch {
    return [];
  }
  return Array.isArray(j) ? j : [j];
}

function cleanDir(value) {
  return (value || "").replace(/^"+|"+$/g, "").trim();
}

// True when an uninstall entry belongs to the directory this smoke installed.
function entryMatchesDir(entry, dir) {
  const norm = path.resolve(dir).toLowerCase();
  const loc = cleanDir(entry.InstallLocation);
  if (loc && path.resolve(loc).toLowerCase() === norm) return true;
  return (entry.UninstallString || "").toLowerCase().includes(norm);
}

function uninstallExeOf(uninstallString) {
  if (!uninstallString) return null;
  const quoted = uninstallString.match(/^"([^"]+)"/);
  if (quoted) return quoted[1];
  return uninstallString.split(/\s+/)[0];
}

async function installerMode(exePath, opts) {
  if (!IS_WIN) fail("--installer is supported on Windows only");
  exePath = path.resolve(exePath);
  requireFile(exePath);

  log(`silent install: ${exePath}`);
  // 25 minutes: the lite installer downloads and extracts the whole runtime.
  const r = spawnSync(exePath, ["/S"], { timeout: 1500000, stdio: "ignore", windowsHide: true });
  if (r.status !== 0) fail(`installer exited ${r.status}`);

  // Prefer the entry this install just created: matching version and an
  // InstallLocation that actually contains the launcher. Dev machines may
  // carry unrelated stale PELDRUN entries from older installers.
  const truth = JSON.parse(fs.readFileSync(path.join(ROOT, "VERSION.json"), "utf8")).version;
  const entries = findUninstallEntries();
  const entry =
    entries.find((e) => {
      const loc = cleanDir(e.InstallLocation);
      return loc && fs.existsSync(path.join(loc, EXE_NAME)) && e.DisplayVersion === truth;
    }) ||
    entries.find((e) => e.DisplayName === "PELDRUN") ||
    entries[0] ||
    null;
  if (!entry) fail("PELDRUN entry not found in Add/Remove Programs after install");
  const unExe = uninstallExeOf(entry.UninstallString);
  // NSIS templates may write InstallLocation wrapped in literal quotes; strip
  // them so path.resolve() sees a real absolute path, not a relative '"C:' token.
  const rawDir = entry.InstallLocation || (unExe ? path.dirname(unExe) : null);
  const installDir = rawDir ? cleanDir(rawDir) : null;
  if (!installDir) fail("cannot resolve InstallLocation from the uninstall entry");
  log(`installed at: ${installDir} (DisplayVersion ${entry.DisplayVersion || "?"})`);
  if (entry.DisplayVersion && entry.DisplayVersion !== truth) {
    fail(`installer DisplayVersion ${entry.DisplayVersion} != VERSION.json ${truth}`);
  }

  await smokeTree(installDir, opts);

  if (!unExe || !fs.existsSync(unExe)) fail(`uninstaller not found: ${unExe}`);
  log(`silent uninstall: ${unExe}`);
  spawnSync(unExe, ["/S"], { timeout: 300000, stdio: "ignore", windowsHide: true });
  // NSIS uninstallers copy themselves to a temp dir and return immediately;
  // file removal and registry cleanup complete asynchronously. Poll for BOTH
  // the executable and OUR uninstall entry to disappear. A stale unrelated
  // PELDRUN entry on a dev machine must not fail this gate.
  const deadline = Date.now() + 120000;
  let ourEntry = null;
  for (;;) {
    const exeGone = !fs.existsSync(path.join(installDir, EXE_NAME));
    ourEntry = findUninstallEntries().find((e) => entryMatchesDir(e, installDir)) || null;
    if ((exeGone && !ourEntry) || Date.now() >= deadline) break;
    await sleep(1000);
  }
  if (fs.existsSync(path.join(installDir, EXE_NAME))) fail("uninstall did not remove the launcher executable");
  if (ourEntry) fail(`uninstall left our Add/Remove Programs entry behind: ${JSON.stringify(ourEntry)}`);
  const leftovers = findUninstallEntries();
  if (leftovers.length > 0) {
    log(`warn: ${leftovers.length} unrelated PELDRUN entry/entries remain (not created by this smoke)`);
  }
  log("PASS: installer smoke (silent install + tree smoke + silent uninstall)");
}

// --- Entry point -------------------------------------------------------------------

const opts = { timeoutMs: timeoutSec * 1000, keep };
if (tree) {
  await smokeTree(tree, opts);
} else {
  await installerMode(installer, opts);
}
