// desktop/scripts/lib/node-runtime.mjs
// D2: stage the pinned Node.js runtime into <env>/node.
//
// Supply-chain contract (mirrors the Python environment):
//   * The exact version AND the SHA256 of the official distribution archive
//     are pinned in desktop/env-config.json (nodeDist), per platform/arch.
//   * The archive is verified BEFORE extraction; a mismatch is fatal.
//   * Only the node binary and its LICENSE are staged (no npm/corepack),
//     which is all the standalone frontend server needs at runtime.
//   * A hash-pinned download is safe from any mirror, so PELDRUN_NODE_DIST_MIRROR
//     can route around a blocked nodejs.org without weakening verification.
//
// Output layout (matches the launcher's runtime resolver):
//   Windows: <env>/node/node.exe
//   POSIX:   <env>/node/bin/node
//   plus     <env>/node/LICENSE
//
// Env vars:
//   PELDRUN_NODE_DIST_MIRROR  base URL override, e.g. https://npmmirror.com/mirrors/node
//   PELDRUN_NODE_ARCHIVE      path to a pre-downloaded archive (offline/CI); still hash-verified

import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { Readable, Transform } from "node:stream";
import { pipeline } from "node:stream/promises";

const DIST_BASE_DEFAULT = "https://nodejs.org/dist";
const MAX_ATTEMPTS = 3;

function sha256File(file) {
  const h = createHash("sha256");
  const fd = fs.openSync(file, "r");
  try {
    const buf = Buffer.alloc(1024 * 1024);
    let n;
    while ((n = fs.readSync(fd, buf, 0, buf.length, null)) > 0) {
      h.update(buf.subarray(0, n));
    }
  } finally {
    fs.closeSync(fd);
  }
  return h.digest("hex");
}

async function downloadVerified(url, dest, expectedSha256, log) {
  for (let attempt = 1; attempt <= MAX_ATTEMPTS; attempt++) {
    try {
      log(`node: downloading ${url} (attempt ${attempt}/${MAX_ATTEMPTS})`);
      const res = await fetch(url, {
        redirect: "follow",
        signal: AbortSignal.timeout(15 * 60 * 1000),
      });
      if (!res.ok || !res.body) {
        throw new Error(`HTTP ${res.status} for ${url}`);
      }
      const hash = createHash("sha256");
      const tmp = `${dest}.part`;
      let received = 0;
      let lastLog = 0;
      await pipeline(
        Readable.fromWeb(res.body),
        new Transform({
          transform(chunk, _enc, cb) {
            hash.update(chunk);
            received += chunk.length;
            const now = Date.now();
            if (now - lastLog > 5000) {
              lastLog = now;
              log(`node: ${(received / 1048576).toFixed(1)} MB received`);
            }
            cb(null, chunk);
          },
        }),
        fs.createWriteStream(tmp)
      );
      const got = hash.digest("hex");
      if (got !== expectedSha256) {
        fs.rmSync(tmp, { force: true });
        throw new Error(`SHA256 mismatch: expected ${expectedSha256}, got ${got}`);
      }
      fs.renameSync(tmp, dest);
      return;
    } catch (err) {
      fs.rmSync(`${dest}.part`, { force: true });
      if (attempt === MAX_ATTEMPTS) throw err;
      const wait = attempt * 3000;
      log(`node: download failed (${err.message}); retrying in ${wait / 1000}s`);
      await new Promise((r) => setTimeout(r, wait));
    }
  }
}

export async function stageNodeRuntime(opts) {
  const {
    config,
    platformKey,
    isWin,
    envDir,
    cacheDir,
    log = console.log,
    tar = "tar",
  } = opts;

  const version = config.nodeVersion;
  const pin = config.nodeDist && config.nodeDist[platformKey];
  if (!version || !pin || !pin.file || !pin.sha256) {
    throw new Error(
      `env-config.json has no nodeDist pin for ${platformKey}; add the official file name and SHA256 (D2).`
    );
  }

  // 1) Obtain the archive (local override, cache reuse, or verified download).
  const nodeCache = path.join(cacheDir, "node");
  fs.mkdirSync(nodeCache, { recursive: true });
  const archive = process.env.PELDRUN_NODE_ARCHIVE
    ? path.resolve(process.env.PELDRUN_NODE_ARCHIVE)
    : path.join(nodeCache, pin.file);

  if (process.env.PELDRUN_NODE_ARCHIVE) {
    if (!fs.existsSync(archive)) {
      throw new Error(`PELDRUN_NODE_ARCHIVE not found: ${archive}`);
    }
    const got = sha256File(archive);
    if (got !== pin.sha256) {
      throw new Error(`PELDRUN_NODE_ARCHIVE SHA256 mismatch: expected ${pin.sha256}, got ${got}`);
    }
    log(`node: using local archive ${archive} (hash verified)`);
  } else if (fs.existsSync(archive) && sha256File(archive) === pin.sha256) {
    log(`node: cache hit ${pin.file} (hash verified)`);
  } else {
    fs.rmSync(archive, { force: true });
    const base = (process.env.PELDRUN_NODE_DIST_MIRROR || DIST_BASE_DEFAULT).replace(/\/+$/, "");
    await downloadVerified(`${base}/v${version}/${pin.file}`, archive, pin.sha256, log);
  }

  // 2) Extract only the node binary + LICENSE into a private temp dir.
  const topDir = pin.file.replace(/\.(zip|tar\.gz)$/, "");
  const binMember = isWin ? `${topDir}/node.exe` : `${topDir}/bin/node`;
  const licMember = `${topDir}/LICENSE`;
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "peldrun-node-"));
  try {
    const flag = pin.file.endsWith(".zip") ? "-xf" : "-xzf";
    const r = spawnSync(tar, [flag, archive, "-C", tmp, binMember, licMember], {
      stdio: "inherit",
    });
    if (r.status !== 0) {
      throw new Error(`node: tar extraction failed (${r.status}) for ${pin.file}`);
    }
    const extractedBin = path.join(tmp, ...binMember.split("/"));
    const extractedLic = path.join(tmp, ...licMember.split("/"));
    if (!fs.existsSync(extractedBin)) {
      throw new Error(`node: ${binMember} missing after extraction`);
    }

    // 3) Stage into <env>/node (clean first to avoid stale files).
    const nodeDir = path.join(envDir, "node");
    fs.rmSync(nodeDir, { recursive: true, force: true });
    const rel = isWin ? "node/node.exe" : "node/bin/node";
    const target = path.join(envDir, ...rel.split("/"));
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.copyFileSync(extractedBin, target);
    if (!isWin) fs.chmodSync(target, 0o755);
    if (fs.existsSync(extractedLic)) {
      fs.copyFileSync(extractedLic, path.join(nodeDir, "LICENSE"));
    }

    // 4) Prove the staged binary is exactly the pinned version.
    const v = spawnSync(target, ["--version"], { encoding: "utf8" });
    const reported = (v.stdout || "").trim();
    if (v.status !== 0 || reported !== `v${version}`) {
      throw new Error(`node: staged binary reports "${reported}", expected v${version}`);
    }
    log(`node: staged ${rel} (${reported}) into ${nodeDir}`);
    return { rel, version, sha256: pin.sha256, file: pin.file };
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}
