// desktop/scripts/stage-packaged.mjs
// Assemble a packaged-layout tree from desktop/build/* plus the compiled Rust
// launcher, so the Phase 2 gate (launcher runs independent of the dev repo)
// can be exercised without an installer.
//
// Desktop-layer staging tool: it only reads the prepare-* outputs and never
// modifies backend / frontend / config sources.
//
// Prerequisites (run once per target platform):
//   node desktop/scripts/prepare-env.mjs        Python + Node + browsers + env.json
//   node desktop/scripts/prepare-code.mjs       build/backend + build/config
//   node desktop/scripts/prepare-frontend.mjs   build/frontend standalone server
//   cargo build --manifest-path desktop/launcher/Cargo.toml [--release]
//
// Usage:
//   node desktop/scripts/stage-packaged.mjs [--release] [--out <dir>]
//
// Output (default desktop/build/packaged), matching launcher paths.rs:
//   <out>/peldrun-launcher(.exe)
//   <out>/resources/backend/omweb/main.py
//   <out>/resources/config/config.toml     sibling of backend => PROJECT_ROOT/config
//   <out>/resources/frontend/server.js
//   <out>/resources/env/{python,node,browsers}
//   <out>/resources/env.json

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const IS_WIN = process.platform === "win32";
const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const DESKTOP = path.join(ROOT, "desktop");
const BUILD = path.join(DESKTOP, "build");

const args = process.argv.slice(2);
const release = args.includes("--release");
const outIdx = args.indexOf("--out");
const OUT =
  outIdx >= 0 && args[outIdx + 1]
    ? path.resolve(args[outIdx + 1])
    : path.join(BUILD, "packaged");

function fail(msg) {
  console.error(`[stage-packaged] ERROR: ${msg}`);
  process.exit(1);
}
function requireFile(p, hint) {
  if (!fs.existsSync(p)) fail(`missing ${p}\n  ${hint}`);
}

// 1) Validate prerequisites before touching anything.
requireFile(path.join(BUILD, "backend", "omweb", "main.py"), "run: node desktop/scripts/prepare-code.mjs");
requireFile(path.join(BUILD, "config", "config.toml"), "run: node desktop/scripts/prepare-code.mjs");
requireFile(path.join(BUILD, "frontend", "server.js"), "run: node desktop/scripts/prepare-frontend.mjs");
requireFile(path.join(BUILD, "env.json"), "run: node desktop/scripts/prepare-env.mjs");
requireFile(
  path.join(BUILD, "env", IS_WIN ? "python/python.exe" : "python/bin/python3"),
  "run: node desktop/scripts/prepare-env.mjs"
);

const exeName = IS_WIN ? "peldrun-launcher.exe" : "peldrun-launcher";
const profile = release ? "release" : "debug";
const exe = path.join(DESKTOP, "launcher", "target", profile, exeName);
requireFile(exe, `build it: cargo build --manifest-path desktop/launcher/Cargo.toml${release ? " --release" : ""}`);

// 2) Assemble the tree (clean first so no stale files survive).
const RES = path.join(OUT, "resources");
fs.rmSync(OUT, { recursive: true, force: true });
fs.mkdirSync(RES, { recursive: true });

function copyDir(rel) {
  console.log(`[stage-packaged] copy ${rel} ...`);
  fs.cpSync(path.join(BUILD, rel), path.join(RES, rel), { recursive: true });
}
copyDir("backend");
copyDir("config");
copyDir("frontend");
copyDir("env");
fs.copyFileSync(path.join(BUILD, "env.json"), path.join(RES, "env.json"));
fs.copyFileSync(exe, path.join(OUT, exeName));

// 3) Verify the manifest contract the launcher relies on (D2).
const manifest = JSON.parse(fs.readFileSync(path.join(RES, "env.json"), "utf8"));
console.log(`[stage-packaged] environment id: ${manifest.id}`);
console.log(`[stage-packaged] python: ${manifest.python}`);
console.log(`[stage-packaged] node:   ${manifest.node || "(missing)"} @ ${manifest.nodeVersion || "?"}`);
console.log(`[stage-packaged] verified: ${manifest.verified}`);
if (!manifest.node || !manifest.nodeVersion) {
  fail("env.json has no node component; re-run prepare-env.mjs with the D2 changes applied");
}

console.log("");
console.log(`[stage-packaged] staged at: ${OUT}`);
console.log("[stage-packaged] run the packaged gate (resources/ is auto-discovered next to the exe):");
console.log(IS_WIN ? `  & "${path.join(OUT, exeName)}"` : `  "${path.join(OUT, exeName)}"`);
