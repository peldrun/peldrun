// desktop/scripts/package-lite.mjs
import fs from 'fs';
import path from 'path';
import { fileURLToPath } from 'url';
import { execSync } from 'child_process';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const rootDir = path.join(__dirname, '..', '..');
const desktopDir = path.join(rootDir, 'desktop');

console.log('🚀 Starting LITE (Online) packaging...');

// 1. Build the Rust launcher in release mode
console.log('🦀 Building Rust launcher...');
execSync('cargo build --release', { cwd: path.join(desktopDir, 'launcher'), stdio: 'inherit' });

// 2. Create the distribution directory
const distDir = path.join(rootDir, 'dist-lite');
if (fs.existsSync(distDir)) fs.rmSync(distDir, { recursive: true });
fs.mkdirSync(distDir, { recursive: true });

// 3. Copy only the launcher executable
const launcherName = process.platform === 'win32' ? 'peldrun-launcher.exe' : 'peldrun-launcher';
const srcLauncher = path.join(desktopDir, 'launcher', 'target', 'release', launcherName);
const destLauncher = path.join(distDir, launcherName);

fs.copyFileSync(srcLauncher, destLauncher);

// 4. Create a minimal env-config.json to tell the launcher which version to download
const envConfig = {
  id: "lite-stub",
  platform: process.platform === 'win32' ? (process.arch === 'arm64' ? 'win32-arm64' : 'win32-x64') : (process.platform === 'darwin' ? (process.arch === 'arm64' ? 'darwin-arm64' : 'darwin-x64') : 'linux-x64'),
  verified: false
};
fs.writeFileSync(path.join(distDir, 'env-config.json'), JSON.stringify(envConfig, null, 2));

console.log('✅ Lite package ready in:', distDir);
