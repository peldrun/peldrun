#!/usr/bin/env node
// desktop/scripts/stamp-version.mjs
/**
 * Single source of truth for the release version: the repository-root VERSION.json.
 *
 * Stamps the release version into every derived manifest (one direction only:
 * truth -> derived, never the reverse):
 *
 *   desktop/package.json              "version"
 *   frontend/package.json             "version"
 *   desktop/launcher/Cargo.toml       [package] version
 *   desktop/launcher/Packager.toml    top-level version
 *   desktop/launcher/Cargo.lock       [[package]] peldrun-launcher version
 *
 * Also enforced (check only, never rewritten):
 *   backend/omweb/VERSION.json .version == VERSION.json .components.omweb.version
 *   Component versions are internal code-version metadata maintained by hand;
 *   they are NOT the release version and are never stamped with it.
 *
 * Usage:
 *   node desktop/scripts/stamp-version.mjs                 stamp all derived files
 *   node desktop/scripts/stamp-version.mjs --check         verify only, exit 1 on drift
 *   node desktop/scripts/stamp-version.mjs --tag v1.2.3    guard tag == v<truth>, then stamp/check
 *
 * In GitHub Actions the tag is picked up automatically from GITHUB_REF_NAME when
 * GITHUB_REF_TYPE == "tag", so a plain invocation on a tag push fails fast if the
 * tag and VERSION.json disagree.
 *
 * Exit codes: 0 = consistent/stamped, 1 = drift, schema error, or tag mismatch.
 */

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const LAUNCHER_PACKAGE = "peldrun-launcher";

// Strict semver 2.0.0 (prerelease and build metadata allowed, e.g. 0.0.0-rc1).
const SEMVER =
  /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*)(?:\.(?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*))*))?(?:\+([0-9a-zA-Z-]+(?:\.[0-9a-zA-Z-]+)*))?$/;

function fail(msg) {
  console.error(`[stamp-version] ERROR: ${msg}`);
  process.exit(1);
}

function readText(rel) {
  const p = path.join(ROOT, rel);
  if (!fs.existsSync(p)) fail(`missing file: ${rel}`);
  return fs.readFileSync(p, "utf8");
}

function readJson(rel) {
  const raw = readText(rel);
  try {
    return JSON.parse(raw);
  } catch (e) {
    fail(`invalid JSON in ${rel}: ${e.message}`);
  }
}

// Preserve the file's existing line endings when rewriting line-based files.
function eolOf(text) {
  return text.includes("\r\n") ? "\r\n" : "\n";
}

// --- CLI --------------------------------------------------------------------

let CHECK = false;
let tag = null;
const argv = process.argv.slice(2);
for (let i = 0; i < argv.length; i++) {
  const a = argv[i];
  if (a === "--check") CHECK = true;
  else if (a === "--tag") {
    tag = argv[++i];
    if (!tag) fail("--tag requires a value (e.g. --tag v1.2.3)");
  } else if (a.startsWith("--tag=")) tag = a.slice("--tag=".length);
  else fail(`unknown argument: ${a}`);
}
if (tag === null && process.env.GITHUB_REF_TYPE === "tag" && process.env.GITHUB_REF_NAME) {
  tag = process.env.GITHUB_REF_NAME;
}

// --- Truth ------------------------------------------------------------------

const truth = readJson("VERSION.json");
const VERSION = truth.version;
if (typeof VERSION !== "string" || !SEMVER.test(VERSION)) {
  fail(`VERSION.json "version" is not valid semver: ${JSON.stringify(VERSION)}`);
}
console.log(`[stamp-version] truth: VERSION.json -> ${VERSION}`);

if (tag !== null) {
  const expected = `v${VERSION}`;
  if (tag !== expected) {
    fail(`tag ${tag} does not match VERSION.json (expected ${expected}). Bump VERSION.json first, then re-tag.`);
  }
  console.log(`[stamp-version] tag guard OK: ${tag}`);
}

// --- Target readers: each returns { rel, current, next } ----------------------

// JSON manifests: replace the single top-level "version" value in place, so
// formatting, key order and the trailing newline are preserved byte-for-byte.
function jsonTarget(rel) {
  const raw = readText(rel);
  let obj;
  try {
    obj = JSON.parse(raw);
  } catch (e) {
    fail(`invalid JSON in ${rel}: ${e.message}`);
  }
  if (typeof obj.version !== "string") fail(`${rel}: no top-level string "version"`);
  const re = /^([ \t]*"version"[ \t]*:[ \t]*")([^"]*)(")/gm;
  const matches = [...raw.matchAll(re)];
  if (matches.length !== 1) {
    fail(`${rel}: expected exactly one "version" key, found ${matches.length} (schema drift; update stamp-version.mjs)`);
  }
  const current = matches[0][2];
  if (current !== obj.version) fail(`${rel}: version key disagrees with parsed JSON (schema drift)`);
  const next = raw.replace(re, (_m, p1, _old, p3) => p1 + VERSION + p3);
  return { rel, current, next };
}

// TOML files: replace version = "..." only inside the given section
// ("[package]") or in the top-level preamble (section = null). Dependency
// versions and section-scoped keys are never touched.
function tomlTarget(rel, section) {
  const raw = readText(rel);
  const eol = eolOf(raw);
  const lines = raw.split(/\r?\n/);
  const isHeader = (l) => /^\s*\[/.test(l);
  let start = 0;
  let end = lines.length;
  if (section) {
    const si = lines.findIndex((l) => l.trim() === section);
    if (si < 0) fail(`${rel}: section ${section} not found`);
    start = si + 1;
    const ei = lines.findIndex((l, i) => i >= start && isHeader(l));
    end = ei < 0 ? lines.length : ei;
  } else {
    const ei = lines.findIndex(isHeader);
    end = ei < 0 ? lines.length : ei;
  }
  const vi = lines.findIndex((l, i) => i >= start && i < end && /^\s*version\s*=\s*"[^"]*"/.test(l));
  if (vi < 0) fail(`${rel}: no version key in ${section || "the top-level preamble"}`);
  const current = lines[vi].match(/"([^"]*)"/)[1];
  const nextLines = lines.slice();
  nextLines[vi] = lines[vi].replace(/"[^"]*"/, `"${VERSION}"`);
  return { rel, current, next: nextLines.join(eol) };
}

// Cargo.lock: update only the launcher's own [[package]] entry so --locked
// builds keep working without a cargo round-trip on the stamping machine.
function cargoLockTarget(rel) {
  const raw = readText(rel);
  const re = new RegExp(
    `(\\[\\[package\\]\\]\\r?\\nname = "${LAUNCHER_PACKAGE}"\\r?\\nversion = ")([^"]*)(")`
  );
  const m = raw.match(re);
  if (!m) fail(`${rel}: [[package]] ${LAUNCHER_PACKAGE} not found (run cargo check once, then retry)`);
  const current = m[2];
  const next = raw.replace(re, (_m, p1, _old, p3) => p1 + VERSION + p3);
  return { rel, current, next };
}

const targets = [
  jsonTarget("desktop/package.json"),
  jsonTarget("frontend/package.json"),
  tomlTarget("desktop/launcher/Cargo.toml", "[package]"),
  tomlTarget("desktop/launcher/Packager.toml", null),
  cargoLockTarget("desktop/launcher/Cargo.lock"),
];

// --- Component consistency (check only, never stamped) ------------------------

const omweb = readJson("backend/omweb/VERSION.json");
const omwebExpected = truth.components && truth.components.omweb && truth.components.omweb.version;
if (typeof omwebExpected !== "string") fail("VERSION.json: components.omweb.version is missing");
if (omweb.version !== omwebExpected) {
  fail(
    `backend/omweb/VERSION.json version ${omweb.version} != VERSION.json components.omweb.version ${omwebExpected}. ` +
      "Component versions are maintained by hand; sync them before releasing."
  );
}
console.log(`[stamp-version] component check OK: omweb ${omweb.version}`);

// --- Apply / verify -----------------------------------------------------------

const drifts = targets.filter((t) => t.current !== VERSION);

if (CHECK) {
  for (const t of drifts) {
    console.error(`[stamp-version] DRIFT: ${t.rel}: ${t.current} != ${VERSION}`);
  }
  if (drifts.length) fail(`${drifts.length} file(s) out of sync (run without --check to stamp)`);
  console.log(`[stamp-version] check OK: all ${targets.length} files at ${VERSION}`);
} else {
  for (const t of drifts) {
    try {
      fs.writeFileSync(path.join(ROOT, t.rel), t.next);
    } catch (e) {
      fail(`cannot write ${t.rel}: ${e.message}`);
    }
    console.log(`[stamp-version] stamped ${t.rel}: ${t.current} -> ${VERSION}`);
  }
  console.log(`[stamp-version] done: ${drifts.length} stamped, ${targets.length - drifts.length} already at ${VERSION}`);
}
