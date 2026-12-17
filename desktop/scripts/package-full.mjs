// desktop/scripts/package-full.mjs
import { execSync } from 'child_process';
import fs from 'fs';
import path from 'path';
import { fileURLToPath } from 'url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const rootDir = path.join(__dirname, '..', '..');
const desktopDir = path.join(rootDir, 'desktop');
const buildDir = path.join(desktopDir, 'build');

console.log('🚀 Starting FULL (Offline) packaging...');

// 1. Build the Rust launcher in release mode
console.log('🦀 Building Rust launcher...');
execSync('cargo build --release', { cwd: path.join(desktopDir, 'launcher'), stdio: 'inherit' });

// 2. Prepare the environment (Python, Node, Playwright)
console.log('📦 Preparing embedded environment...');
execSync('node scripts/prepare-env.mjs', { cwd: desktopDir, stdio: 'inherit' });

// 3. Build the frontend (Next.js standalone)
console.log('🎨 Building frontend...');
execSync('node scripts/prepare-frontend.mjs', { cwd: desktopDir, stdio: 'inherit' });

// 4. Create the distribution directory
const distDir = path.join(rootDir, 'dist-full');
if (fs.existsSync(distDir)) fs.rmSync(distDir, { recursive: true });
fs.mkdirSync(distDir, { recursive: true });

// 5. Copy artifacts
const launcherName = process.platform === 'win32' ? 'peldrun-launcher.exe' : 'peldrun-launcher';
const srcLauncher = path.join(desktopDir, 'launcher', 'target', 'release', launcherName);
const destLauncher = path.join(distDir, launcherName);

fs.copyFileSync(srcLauncher, destLauncher);
fs.cpSync(buildDir, path.join(distDir, 'build'), { recursive: true });

console.log('✅ Full package ready in:', distDir);
