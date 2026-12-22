// desktop/scripts/build-linux.mjs
// Build the Linux AppImage for PELDRUN.
//
// Prerequisites (MUST be run ON Linux):
//   node desktop/scripts/prepare-env.mjs
//   node desktop/scripts/prepare-code.mjs
//   node desktop/scripts/prepare-frontend.mjs
//   cargo build --release --manifest-path desktop/launcher/Cargo.toml
//   appimagetool (must be in PATH or set APPIMAGETOOL env var)
//
// Usage:
//   node desktop/scripts/build-linux.mjs [--out-dir <dir>] [--build-dir <dir>]

import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import os from "node:os";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const DESKTOP = path.join(ROOT, "desktop");
const BUILD = path.join(DESKTOP, "build");

const log = (m) => console.log(`[linux-build] ${m}`);
function fail(m) {
  console.error(`[linux-build] ERROR: ${m}`);
  process.exit(1);
}

if (os.platform() !== "linux") {
  fail("This script must be run on Linux to build the AppImage.");
}

const argv = process.argv.slice(2);
const outIdx = argv.indexOf("--out-dir");
const OUT_DIR = path.resolve(outIdx >= 0 && argv[outIdx + 1] ? argv[outIdx + 1] : path.join(DESKTOP, "launcher", "dist"));
const buildIdx = argv.indexOf("--build-dir");
const BUILD_DIR = path.resolve(buildIdx >= 0 && argv[buildIdx + 1] ? argv[buildIdx + 1] : BUILD);

const version = JSON.parse(fs.readFileSync(path.join(ROOT, "VERSION.json"), "utf8")).version || "0.0.0";
const appName = "PELDRUN";
const appDir = path.join(OUT_DIR, `${appName}.AppDir`);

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
if (!env.platform.startsWith("linux-")) {
  fail(`env.json is for "${env.platform}", expected linux-x64 or linux-arm64`);
}

// 2. Assemble the AppDir
log(`Assembling ${appName}.AppDir ...`);
fs.rmSync(appDir, { recursive: true, force: true });

const usrBinDir = path.join(appDir, "usr", "bin");
const usrShareDir = path.join(appDir, "usr", "share");
const usrShareApps = path.join(usrShareDir, "applications");
const usrShareIcons = path.join(usrShareDir, "icons", "hicolor", "256x256", "apps");

fs.mkdirSync(usrBinDir, { recursive: true });
fs.mkdirSync(usrShareApps, { recursive: true });
fs.mkdirSync(usrShareIcons, { recursive: true });

const launcherBin = path.join(DESKTOP, "launcher", "target", "release", "peldrun-launcher");
fs.copyFileSync(launcherBin, path.join(usrBinDir, "peldrun-launcher"));
fs.chmodSync(path.join(usrBinDir, "peldrun-launcher"), 0o755);

fs.symlinkSync("usr/bin/peldrun-launcher", path.join(appDir, "AppRun"));

// paths.rs (2b) discovers packaged resources at <prefix>/lib/peldrun-launcher/resources
// where prefix is APPDIR or the usr/ ancestor of usr/bin. usr/share/peldrun is NOT
// probed, so the payload must live under usr/lib to match the launcher contract
// (the same layout cargo-packager produces for the deb/AppImage flavors).
const resourcesDir = path.join(appDir, "usr", "lib", "peldrun-launcher", "resources");
fs.mkdirSync(resourcesDir, { recursive: true });
for (const dir of ["backend", "config", "frontend", "env"]) {
  log(`  staging ${dir} ...`);
  fs.cpSync(path.join(BUILD_DIR, dir), path.join(resourcesDir, dir), { recursive: true });
}
fs.copyFileSync(path.join(BUILD_DIR, "env.json"), path.join(resourcesDir, "env.json"));

const desktopFile = `[Desktop Entry]
Name=${appName}
Exec=peldrun-launcher
Icon=peldrun
Type=Application
Categories=Development;Utility;
Comment=Professional AI Agent Execution Environment`;
fs.writeFileSync(path.join(usrShareApps, "peldrun.desktop"), desktopFile);
// appimagetool expects the desktop entry to be discoverable from the AppDir root.
fs.copyFileSync(path.join(usrShareApps, "peldrun.desktop"), path.join(appDir, "peldrun.desktop"));

const iconSrc = path.join(DESKTOP, "launcher", "icon.png");
const iconDst = path.join(usrShareIcons, "peldrun.png");
if (fs.existsSync(iconSrc)) {
  fs.copyFileSync(iconSrc, iconDst);
} else {
  const minimalPng = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64");
  fs.writeFileSync(iconDst, minimalPng);
  log("  warning: desktop/launcher/icon.png not found, using placeholder icon");
}
// Root-level icon copies: appimagetool uses .DirIcon for the AppImage thumbnail.
fs.copyFileSync(iconDst, path.join(appDir, "peldrun.png"));
fs.copyFileSync(iconDst, path.join(appDir, ".DirIcon"));

const metainfoDir = path.join(usrShareDir, "metainfo");
fs.mkdirSync(metainfoDir, { recursive: true });
const metainfoFile = `<?xml version="1.0" encoding="UTF-8"?>
<component type="desktop-application">
  <id>com.peldrun.desktop</id>
  <name>${appName}</name>
  <summary>Professional AI Agent Execution Environment</summary>
  <metadata_license>CC0-1.0</metadata_license>
  <project_license>Apache-2.0</project_license>
  <description>
    <p>PELDRUN is designed for tasks where the answer is not enough. It provides a controllable execution system for AI agents.</p>
  </description>
  <launchable type="desktop-id">peldrun.desktop</launchable>
</component>`;
fs.writeFileSync(path.join(metainfoDir, "com.peldrun.desktop.metainfo.xml"), metainfoFile);

log(`${appName}.AppDir assembled at ${appDir}`);

// 3. Create AppImage
const appImageFile = path.join(OUT_DIR, `PELDRUN_${version}_linux.AppImage`);
log(`Creating AppImage: ${appImageFile} ...`);
fs.rmSync(appImageFile, { force: true });

const appimagetool = process.env.APPIMAGETOOL || "appimagetool";
const arch = os.arch() === "arm64" ? "aarch64" : "x86_64";

const aiTool = spawnSync(appimagetool, [
  "-a", arch,
  appDir,
  appImageFile
], {
  stdio: "inherit",
  env: { ...process.env, ARCH: arch }
});

if (aiTool.status !== 0) {
  fail(`${appimagetool} failed with code ${aiTool.status}. Ensure it is installed and in PATH.`);
}

fs.chmodSync(appImageFile, 0o755);
log(`Successfully built ${appImageFile}`);
