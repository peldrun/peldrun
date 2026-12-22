#!/usr/bin/env node
// desktop/scripts/prepare-frontend.mjs
/**
 * Builds the Next.js frontend as a standalone server and stages it in
 * desktop/build/frontend (server.js + minimal node_modules + static + public).
 *
 * The backend URL is baked into the build (next.config.mjs rewrites are
 * evaluated at build time). The default below matches the fixed value used
 * by .github/workflows/ci.yml. In the packaged app the launcher's reverse
 * proxy routes /api/* directly to the backend's dynamic port, so the baked
 * URL only matters when the frontend server is reached directly (CI, dev).
 *
 * Note: layout.tsx uses next/font/google, which downloads fonts during
 * `next build` — the machine running this needs internet access.
 */

import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const IS_WIN = process.platform === "win32";
const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
const FRONT = path.join(ROOT, "frontend");
const DEST = path.join(ROOT, "desktop", "build", "frontend");

// Build-time backend origin for the Next.js rewrites. Keep the default in
// sync with .github/workflows/ci.yml (frontend-build job). An explicit
// PELDRUN_BACKEND_URL in the environment wins, mirroring next.config.mjs
// precedence and its trailing-slash normalization.
const DEFAULT_BACKEND_URL = "http://127.0.0.1:18088";
const BACKEND_URL = (process.env.PELDRUN_BACKEND_URL || DEFAULT_BACKEND_URL).replace(/\/+$/, "");

function run(args, env = {}) {
  // npm is npm.cmd on Windows, which needs a shell to be spawned.
  const r = spawnSync("npm", args, {
    cwd: FRONT,
    stdio: "inherit",
    shell: IS_WIN,
    env: { ...process.env, ...env },
  });
  if (r.status !== 0) throw new Error(`npm ${args.join(" ")} failed (${r.status})`);
}

if (!fs.existsSync(path.join(FRONT, "node_modules"))) run(["ci", "--no-audit", "--no-fund"]);

// Release staging must be deterministic and match CI (fresh checkout + one
// build). Turbopack reuses its persistent cache across `next dev` and
// `next build`, and dev-time artifacts (e.g. .next/server/route-cache entries
// with "$$" segment names) can leak into the standalone trace. NSIS cannot
// represent "$" in file paths, so such leakage breaks makensis late with a
// cryptic "no files found" error. Start from a clean .next every time.
fs.rmSync(path.join(FRONT, ".next"), { recursive: true, force: true });

console.log("Baking backend URL into the frontend build:", BACKEND_URL);
run(["run", "build"], {
  PELDRUN_STANDALONE: "1",
  PELDRUN_BACKEND_URL: BACKEND_URL,
  NEXT_TELEMETRY_DISABLED: "1",
});

const standalone = path.join(FRONT, ".next", "standalone");
if (!fs.existsSync(path.join(standalone, "server.js"))) {
  throw new Error("`.next/standalone/server.js` not found — is output: 'standalone' enabled (PELDRUN_STANDALONE=1)?");
}

fs.rmSync(DEST, { recursive: true, force: true });
fs.mkdirSync(path.dirname(DEST), { recursive: true });
fs.cpSync(standalone, DEST, { recursive: true });
fs.cpSync(path.join(FRONT, ".next", "static"), path.join(DEST, ".next", "static"), { recursive: true });
if (fs.existsSync(path.join(FRONT, "public"))) {
  fs.cpSync(path.join(FRONT, "public"), path.join(DEST, "public"), { recursive: true });
}

// The full-route cache and the build cache are regenerable at runtime and
// can contain App Router "$$" segment names that NSIS cannot package. Drop
// them from the staged tree; Next.js rebuilds them on first request.
for (const rel of [".next/server/route-cache", ".next/cache"]) {
  fs.rmSync(path.join(DEST, rel), { recursive: true, force: true });
}

// Guard: cargo-packager's NSIS file list does not escape "$", and NSIS treats
// it as a variable/escape prefix. Any "$" in a staged path would abort
// makensis with a misleading "no files found" at a generated script line.
// Fail here instead, naming the exact offending path.
function findDollarPaths(dir, base = dir) {
  const hits = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.name.includes("$")) hits.push(path.relative(base, full));
    if (entry.isDirectory()) hits.push(...findDollarPaths(full, base));
  }
  return hits;
}
const dollarHits = findDollarPaths(DEST);
if (dollarHits.length > 0) {
  throw new Error(
    `Staged frontend contains "$" in ${dollarHits.length} path(s), which NSIS cannot package:\n` +
      dollarHits.slice(0, 10).map((p) => `  - ${p}`).join("\n") +
      "\nRemove the source of these paths (build cache leakage) before packaging."
  );
}
console.log("Frontend staged in", DEST);
