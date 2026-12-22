// desktop/scripts/build-lite-installer.mjs
// Build the lightweight (online) Windows installer.
//
// The installer carries only the launcher, backend, frontend and configuration.
// The runtime layer (Python, Node, Chromium) is the environment archive that
// prepare-env.mjs produced; the installer downloads it from GitHub Releases at
// install time and refuses to use it unless its SHA-256 digest matches the one
// baked in here.
//
// Prerequisites (same as the full installer):
//   node desktop/scripts/prepare-env.mjs        (with PELDRUN_ENV_URL_TEMPLATE set, archive enabled)
//   node desktop/scripts/prepare-code.mjs
//   node desktop/scripts/prepare-frontend.mjs
//   cargo build --release --manifest-path desktop/launcher/Cargo.toml
//   makensis (NSIS 3.x) on PATH, or pass --makensis
//
// Usage:
//   node desktop/scripts/build-lite-installer.mjs [options]
//
// Options:
//   --launcher <path>   launcher executable (default launcher/target/release/peldrun-launcher.exe)
//   --out-dir <dir>     output directory (default desktop/launcher/dist)
//   --build-dir <dir>   prepare-* output directory (default desktop/build)
//   --sha256 <hex>      digest of the PUBLISHED archive; overrides env.json. CI passes the value
//                       read back from the release so a re-published archive can never disagree
//                       with the digest baked into an installer.
//   --url <https-url>   archive URL; overrides env.json
//   --makensis <path>   makensis executable
//   --allow-unverified  accept an environment that is not hash-verified (local testing only)
//   --dry-run           stage the payload and print the makensis command without running it
//   --probe             only locate makensis (exit 0 and print its path, or exit 1)

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const DESKTOP = path.join(ROOT, "desktop");
const NSI = path.join(DESKTOP, "installer", "online.nsi");

const log = (m) => console.log(`[lite-installer] ${m}`);
function fail(m) {
  console.error(`[lite-installer] ERROR: ${m}`);
  process.exit(1);
}

// --- Argument parsing -------------------------------------------------------------

const argv = process.argv.slice(2);
const flag = (name) => argv.includes(name);
function option(name) {
  const i = argv.indexOf(name);
  if (i < 0) return null;
  const v = argv[i + 1];
  if (!v || v.startsWith("--")) fail(`${name} requires a value`);
  return v;
}

const BUILD = path.resolve(option("--build-dir") || path.join(DESKTOP, "build"));
const OUT_DIR = path.resolve(option("--out-dir") || path.join(DESKTOP, "launcher", "dist"));
const LAUNCHER = path.resolve(
  option("--launcher") || path.join(DESKTOP, "launcher", "target", "release", "peldrun-launcher.exe")
);
const dryRun = flag("--dry-run");

// --- makensis discovery -----------------------------------------------------------

function findMakensis() {
  const candidates = [];
  const explicit = option("--makensis") || process.env.MAKENSIS;
  if (explicit) candidates.push(explicit);

  const exeName = process.platform === "win32" ? "makensis.exe" : "makensis";
  for (const dir of (process.env.PATH || "").split(path.delimiter)) {
    if (dir) candidates.push(path.join(dir, exeName));
  }
  if (process.platform === "win32") {
    for (const base of [process.env["ProgramFiles(x86)"], process.env.ProgramFiles]) {
      if (base) candidates.push(path.join(base, "NSIS", "makensis.exe"));
    }
    // cargo-packager downloads its own NSIS toolset into the user cache.
    if (process.env.LOCALAPPDATA) {
      candidates.push(path.join(process.env.LOCALAPPDATA, ".cargo-packager", "NSIS", "makensis.exe"));
    }
  }
  return candidates.find((c) => {
    try {
      return fs.statSync(c).isFile();
    } catch {
      return false;
    }
  });
}

if (flag("--probe")) {
  const found = findMakensis();
  if (!found) process.exit(1);
  console.log(found);
  process.exit(0);
}

// --- Inputs -----------------------------------------------------------------------

function readJson(file, hint) {
  if (!fs.existsSync(file)) fail(`missing ${file}\n  ${hint}`);
  try {
    return JSON.parse(fs.readFileSync(file, "utf8"));
  } catch (e) {
    return fail(`${file} is not valid JSON: ${e.message}`);
  }
}

const version = String(readJson(path.join(ROOT, "VERSION.json"), "VERSION.json is the single version source").version || "");
const versionMatch = version.match(/^(\d+)\.(\d+)\.(\d+)/);
if (!versionMatch) fail(`VERSION.json version "${version}" does not start with x.y.z`);
const versionNum = `${versionMatch[1]}.${versionMatch[2]}.${versionMatch[3]}.0`;

const env = readJson(path.join(BUILD, "env.json"), "run: node desktop/scripts/prepare-env.mjs");

if (env.platform !== "win32-x64") {
  fail(`the lite installer is Windows only; env.json is for "${env.platform}"`);
}
if (env.verified !== true && !flag("--allow-unverified")) {
  fail("env.json is not hash-verified; refusing to ship an installer for it (use --allow-unverified for local tests)");
}
for (const key of ["file", "python", "node"]) {
  if (!env[key]) fail(`env.json has no "${key}" field; rebuild it with prepare-env.mjs`);
}

const sha256Source = option("--sha256") ? "--sha256" : "env.json";
const sha256 = String(option("--sha256") || env.sha256 || "").trim().toLowerCase();
if (!sha256) {
  fail("no SHA-256 for the environment archive (env.json.sha256 is empty; run prepare-env.mjs without PELDRUN_NO_ARCHIVE)");
}
if (!/^[0-9a-f]{64}$/.test(sha256)) {
  fail(`the SHA-256 from ${sha256Source} is not 64 hexadecimal characters: ${sha256}`);
}

const archiveUrl = String(option("--url") || env.url || "").trim();
if (!archiveUrl) {
  fail("no archive URL (env.json.url is empty; run prepare-env.mjs with PELDRUN_ENV_URL_TEMPLATE set)");
}
let parsedUrl;
try {
  parsedUrl = new URL(archiveUrl);
} catch {
  fail(`archive URL is not a valid URL: ${archiveUrl}`);
}
if (parsedUrl.protocol !== "https:") fail(`archive URL must use https: ${archiveUrl}`);
if (!parsedUrl.pathname.endsWith(`/${env.file}`)) {
  fail(`archive URL does not end with the archive file name ${env.file}: ${archiveUrl}`);
}

const sizeMb = env.size ? Math.max(1, Math.ceil(Number(env.size) / (1024 * 1024))) : 0;
if (!sizeMb) fail("env.json has no archive size; rebuild it with prepare-env.mjs");

// --- Stage the payload ------------------------------------------------------------

const required = [
  [path.join(BUILD, "backend", "omweb", "main.py"), "run: node desktop/scripts/prepare-code.mjs"],
  [path.join(BUILD, "config", "config.toml"), "run: node desktop/scripts/prepare-code.mjs"],
  [path.join(BUILD, "frontend", "server.js"), "run: node desktop/scripts/prepare-frontend.mjs"],
  [LAUNCHER, "run: cargo build --release --manifest-path desktop/launcher/Cargo.toml"],
  [path.join(DESKTOP, "launcher", "icon.ico"), "desktop/launcher/icon.ico is missing from the repository"],
];
for (const [file, hint] of required) {
  if (!fs.existsSync(file)) fail(`missing ${file}\n  ${hint}`);
}

const PAYLOAD = path.join(BUILD, "lite-payload");
fs.rmSync(PAYLOAD, { recursive: true, force: true });
fs.mkdirSync(path.join(PAYLOAD, "resources"), { recursive: true });
fs.copyFileSync(LAUNCHER, path.join(PAYLOAD, "peldrun-launcher.exe"));
fs.copyFileSync(path.join(DESKTOP, "launcher", "icon.ico"), path.join(PAYLOAD, "icon.ico"));
for (const dir of ["backend", "config", "frontend"]) {
  log(`stage ${dir} ...`);
  fs.cpSync(path.join(BUILD, dir), path.join(PAYLOAD, "resources", dir), { recursive: true });
}
fs.copyFileSync(path.join(BUILD, "env.json"), path.join(PAYLOAD, "resources", "env.json"));

// The runtime layer must never be part of the installer payload.
if (fs.existsSync(path.join(PAYLOAD, "resources", "env"))) fail("internal error: runtime layer found in the payload");

// --- Compile ----------------------------------------------------------------------

fs.mkdirSync(OUT_DIR, { recursive: true });
const outFile = path.join(OUT_DIR, `PELDRUN_${version}_x64-online-setup.exe`);

const defines = {
  APP_VERSION: version,
  APP_VERSION_NUM: versionNum,
  PAYLOAD_DIR: PAYLOAD,
  OUT_FILE: outFile,
  ENV_URL: archiveUrl,
  ENV_FILE: env.file,
  ENV_SHA256: sha256,
  ENV_SIZE_MB: String(sizeMb),
  ENV_PYTHON_REL: String(env.python).replace(/\//g, "\\"),
  ENV_NODE_REL: String(env.node).replace(/\//g, "\\"),
};
// The license page in online.nsi reads this file at compile time.
defines.LICENSE_FILE = path.join(ROOT, "LICENSE");
// "-D" (not "/D") so that MSYS path conversion in Git Bash cannot rewrite the arguments.
const makensisArgs = ["-V2", ...Object.entries(defines).map(([k, v]) => `-D${k}=${v}`), NSI];

log(`version ${version}, archive ${env.file} (${sizeMb} MiB)`);
log(`archive url: ${archiveUrl}`);
log(`archive sha256: ${sha256}`);

if (dryRun) {
  log("dry run: payload staged, makensis not executed");
  log(`makensis ${makensisArgs.map((a) => (/\s/.test(a) ? JSON.stringify(a) : a)).join(" ")}`);
  process.exit(0);
}

fs.rmSync(outFile, { force: true });
const makensis = findMakensis();
if (!makensis) {
  fail("makensis not found. Install NSIS 3.x (for example: choco install nsis) or pass --makensis <path>");
}
log(`makensis: ${makensis}`);
const r = spawnSync(makensis, makensisArgs, { stdio: "inherit", cwd: path.dirname(NSI) });
if (r.error) fail(`cannot run makensis: ${r.error.message}`);
if (r.status !== 0) fail(`makensis exited with code ${r.status}`);
if (!fs.existsSync(outFile)) fail(`makensis reported success but ${outFile} does not exist`);

const hash = createHash("sha256");
hash.update(fs.readFileSync(outFile));
log(`built ${outFile} (${(fs.statSync(outFile).size / (1024 * 1024)).toFixed(1)} MiB, sha256 ${hash.digest("hex")})`);
log(`host: ${os.platform()}-${os.arch()}`);
