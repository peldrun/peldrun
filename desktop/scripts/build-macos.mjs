// desktop/scripts/build-macos.mjs
// Build the macOS .app bundle and .dmg installer for PELDRUN.
//
// Prerequisites (MUST be run ON macOS):
//   node desktop/scripts/prepare-env.mjs
//   node desktop/scripts/prepare-code.mjs
//   node desktop/scripts/prepare-frontend.mjs
//   cargo build --release --manifest-path desktop/launcher/Cargo.toml
//
// Usage:
//   node desktop/scripts/build-macos.mjs [--out-dir <dir>] [--build-dir <dir>]

import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import os from "node:os";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const DESKTOP = path.join(ROOT, "desktop");
const BUILD = path.join(DESKTOP, "build");

const log = (m) => console.log(`[macos-build] ${m}`);
function fail(m) {
  console.error(`[macos-build] ERROR: ${m}`);
  process.exit(1);
}

if (os.platform() !== "darwin") {
  fail("This script must be run on macOS to build the macOS bundle.");
}

const argv = process.argv.slice(2);
const outIdx = argv.indexOf("--out-dir");
const OUT_DIR = path.resolve(outIdx >= 0 && argv[outIdx + 1] ? argv[outIdx + 1] : path.join(DESKTOP, "launcher", "dist"));
const buildIdx = argv.indexOf("--build-dir");
const BUILD_DIR = path.resolve(buildIdx >= 0 && argv[buildIdx + 1] ? argv[buildIdx + 1] : BUILD);

const version = JSON.parse(fs.readFileSync(path.join(ROOT, "VERSION.json"), "utf8")).version || "0.0.0";
const appName = "PELDRUN";
const appDir = path.join(OUT_DIR, `${appName}.app`);
const contentsDir = path.join(appDir, "Contents");
const macosDir = path.join(contentsDir, "MacOS");
const resourcesDir = path.join(contentsDir, "Resources");

// 1. Validate prerequisites
const required = [
  [path.join(BUILD_DIR, "backend", "omweb", "main.py"), "run: node desktop/scripts/prepare-code.mjs"],
  [path.join(BUILD_DIR, "config", "config.toml"), "run: node desktop/scripts/prepare-code.mjs"],
  [path.join(BUILD_DIR, "frontend", "server.js"), "run: node desktop/scripts/prepare-frontend.mjs"],
  [path.join(BUILD_DIR, "env.json"), "run: node desktop/scripts/prepare-env.mjs"],
  [path.join(DESKTOP, "launcher", "target", "release", "peldrun-launcher"), "run: cargo build --release --manifest-path desktop/launcher/Cargo.toml"],
];

for (const [file, hint] of required) {
  if (!fs.existsSync(file)) fail(`missing ${file}\n  ${hint}`);
}

const env = JSON.parse(fs.readFileSync(path.join(BUILD_DIR, "env.json"), "utf8"));
if (env.platform !== "darwin-arm64" && env.platform !== "darwin-x64") {
  fail(`env.json is for "${env.platform}", expected darwin-arm64 or darwin-x64`);
}

// 2. Assemble the .app bundle
log(`Assembling ${appName}.app ...`);
fs.rmSync(appDir, { recursive: true, force: true });
fs.mkdirSync(macosDir, { recursive: true });
fs.mkdirSync(resourcesDir, { recursive: true });

const launcherBin = path.join(DESKTOP, "launcher", "target", "release", "peldrun-launcher");
fs.copyFileSync(launcherBin, path.join(macosDir, "peldrun-launcher"));
fs.chmodSync(path.join(macosDir, "peldrun-launcher"), 0o755);

for (const dir of ["backend", "config", "frontend", "env"]) {
  log(`  staging ${dir} ...`);
  fs.cpSync(path.join(BUILD_DIR, dir), path.join(resourcesDir, dir), { recursive: true });
}
fs.copyFileSync(path.join(BUILD_DIR, "env.json"), path.join(resourcesDir, "env.json"));

const infoPlist = `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleExecutable</key>
  <string>peldrun-launcher</string>
  <key>CFBundleIdentifier</key>
  <string>com.peldrun.desktop</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>${appName}</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${version}</string>
  <key>CFBundleVersion</key>
  <string>${version}</string>
  <key>LSMinimumSystemVersion</key>
  <string>12.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>LSUIElement</key>
  <true/>
</dict>
</plist>`;
fs.writeFileSync(path.join(contentsDir, "Info.plist"), infoPlist);

log(`${appName}.app assembled at ${appDir}`);

// 3. Create .dmg
const dmgFile = path.join(OUT_DIR, `PELDRUN_${version}_macos.dmg`);
log(`Creating DMG: ${dmgFile} ...`);
fs.rmSync(dmgFile, { force: true });

const dmgStage = path.join(OUT_DIR, "dmg-stage");
fs.rmSync(dmgStage, { recursive: true, force: true });
fs.mkdirSync(dmgStage, { recursive: true });

// Best-effort ad-hoc signature: Apple Silicon requires at least an ad-hoc
// signature for local execution. This is NOT Developer ID signing or
// notarization (tracked as P4 in release.yml); downloaded copies still show
// the unidentified-developer Gatekeeper prompt.
const adhoc = spawnSync("codesign", ["--force", "--deep", "--sign", "-", appDir], { stdio: "inherit" });
if (adhoc.status !== 0) {
  log("warning: ad-hoc codesign failed; continuing unsigned (local testing only)");
}

// Copy the real bundle into the staging folder. A symlink to the build
// machine's absolute path would be preserved by hdiutil and dangle on the
// end user's machine (release.yml's hdiutil fallback uses cp -R as well).
fs.cpSync(appDir, path.join(dmgStage, `${appName}.app`), { recursive: true, verbatimSymlinks: true });
fs.symlinkSync("/Applications", path.join(dmgStage, "Applications"), "dir");

const hdiutil = spawnSync("hdiutil", [
  "create",
  "-volname",
  appName,
  "-srcfolder",
  dmgStage,
  "-ov",
  "-format",
  "UDZO",
  dmgFile
], { stdio: "inherit" });

if (hdiutil.status !== 0) {
  fail(`hdiutil failed with code ${hdiutil.status}`);
}

fs.rmSync(dmgStage, { recursive: true, force: true });
log(`Successfully built ${dmgFile}`);
