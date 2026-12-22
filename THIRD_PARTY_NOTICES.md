<!-- THIRD_PARTY_NOTICES.md -->
# Third-Party Notices

PELDRUN itself is licensed under the Apache License, Version 2.0 (see `LICENSE`).
Packaged PELDRUN installers additionally redistribute the third-party components
below. Each component remains under its own license; full license texts ship
inside the bundled runtimes at the locations listed here.

## Bundled runtimes

| Component | Version | License | Full text location (inside an installation) |
| --- | --- | --- | --- |
| CPython (python-build-standalone) | 3.12 (pinned by `desktop/env-config.json` `pbsTag`) | PSF License Agreement + bundled dependency licenses | `resources/env/python/LICENSE.txt` and the `share/licenses` tree of the distribution |
| Node.js | 22.24.0 (pinned + SHA-256 per platform in `desktop/env-config.json`) | MIT, with bundled third-party components (V8, OpenSSL, npm, etc.) under their own licenses | `resources/env/node/LICENSE` |
| Chromium (Playwright build) | pinned by the locked `playwright` package | BSD-3-Clause and other per-component licenses | `resources/env/browsers/**` (see the Chromium `LICENSE` / credits files shipped with the build) |
| Playwright | pinned in `desktop/locks/*.txt` | Apache-2.0 | `resources/backend` site-packages `playwright` dist-info `LICENSE` |

## Bundled Python packages

All Python packages are installed from the hash-locked manifests in
`desktop/locks/<platform>.txt` (`pip install --require-hashes --no-deps`).
Each package's license text ships in its `*.dist-info` directory under
`resources/env/python/` (or the platform-equivalent site-packages path).
The lock files are the authoritative inventory of names and exact versions.

## Bundled frontend

The Next.js standalone server (`resources/frontend`) embeds Next.js (MIT),
React (MIT) and their npm dependency tree as built from
`frontend/package-lock.json`. License texts of npm dependencies remain in the
corresponding `node_modules/**/LICENSE` files of the standalone output.

## Launcher (Rust)

The launcher binary statically links the crates listed in
`desktop/launcher/Cargo.lock` (permissive licenses: MIT / Apache-2.0 / BSD /
ISC / Zlib family). On Windows it links against the OS-provided Win32 API
surface only.

## Notes

- Nothing is downloaded at first run; every component above is inside the
  installer (the Windows online installer downloads the same pinned,
  SHA-256-verified runtime archive at install time).
- If you add a dependency, regenerate the locks (`npm run lock` in `desktop/`)
  and review its license before releasing.
