# desktop/docs/CODE_SIGNING.md
# Code signing setup for PELDRUN desktop releases.

Code signing is **postponed** until release readiness. This document records
what will be required once signing credentials are available.

## Windows (Authenticode)

Required for: NSIS `.exe` installers, the launcher `.exe`, and any updater
payloads. Without signing, SmartScreen shows an "Unknown publisher" warning.

### Prerequisites

- An Authenticode code-signing certificate from a public CA (OV or EV).
  EV certificates bypass SmartScreen reputation building immediately.
- The certificate exported as `.pfx` with a password.

### GitHub Secrets to configure

| Secret | Purpose |
|---|---|
| `WINDOWS_CERT_PFX_BASE64` | Base64 of the `.pfx` file |
| `WINDOWS_CERT_PASSWORD` | Password protecting the `.pfx` |
| `WINDOWS_TIMESTAMP_URL` | RFC 3161 timestamp endpoint |

### wiring

1. In CI, decode the base64 secret to a temporary `.pfx` file.
2. Import the certificate into the runner's certificate store.
3. Enable the signing block in `desktop/launcher/Packager.toml`:

   ```toml
   [windows]
   certificate-thumbprint = "<sha1 thumbprint>"
   digest-algorithm      = "sha256"
   timestamp-url         = "http://timestamp.digicert.com"
   ```

4. Verify every produced binary and installer via `signtool verify /pa /v`.

## macOS (Developer ID + Notarization)

Required for: `.dmg` and `.app` bundles. Without signing and notarization,
Gatekeeper blocks launches on end-user machines.

### Prerequisites

- An active Apple Developer Program membership.
- A "Developer ID Application" certificate exported as `.p12`.
- An Apple ID with an app-specific password for notarization.

### GitHub Secrets to configure

| Secret | Purpose |
|---|---|
| `MACOS_CERT_P12_BASE64` | Base64 of the `.p12` |
| `MACOS_CERT_PASSWORD` | Password for the `.p12` |
| `MACOS_KEYCHAIN_PASSWORD` | Password for the temporary CI keychain |
| `MACOS_NOTARIZATION_APPLE_ID` | Apple ID used for notarization |
| `MACOS_NOTARIZATION_PASSWORD` | App-specific password |
| `MACOS_NOTARIZATION_TEAM_ID` | Apple Developer team ID |

### Wiring

1. In CI, create a temporary keychain, import the `.p12` into it, and unlock.
2. In `Packager.toml`:

   ```toml
   [macos]
   signing-identity = "Developer ID Application: <Org> (<TEAMID>)"
   ```

3. After packaging, run `xcrun notarytool submit --wait` on the `.dmg`,
   then `xcrun stapler staple` to attach the notarization ticket.

## Linux (Repository signing — optional)

Linux distributions generally accept unsigned `.deb`/`.AppImage` files.
If we later ship a repository, we would sign the `Release` file with a
dedicated GPG key. AppImage distribution via GitHub Releases can optionally
embed a detached `.sig` per release, verified by the user.

## Verification checklist before every release

- [ ] Windows: `signtool verify /pa /v PELDRUN_<ver>_x64-setup.exe`
- [ ] macOS: `spctl --assess --type execute PELDRUN.app` returns `accepted`
- [ ] macOS: `xcrun stapler validate PELDRUN.dmg` succeeds
- [ ] Every asset listed in the release has a corresponding checksum
- [ ] Checksums are computed on the signed artifacts, not on intermediates
```

---

## الخطوة 6 — توسعة CI ليشمل macOS x64 و Linux arm64

**الملف:** `.github/workflows/release.yml` — استبدال كامل (الملف صغير بما يكفي)

```yaml
# .github/workflows/release.yml
# Builds native desktop installers with cargo-packager and publishes them
# to a GitHub Release when a version tag is pushed.

name: Desktop Release

on:
  push:
    tags:
      - 'v*'

permissions:
  contents: write

jobs:
  build:
    strategy:
      fail-fast: false
      matrix:
        include:
          - os: windows-latest
            platform: windows
            arch: x64
            formats: "nsis,wix"
          - os: macos-14
            platform: macos
            arch: arm64
            formats: "dmg"
          - os: macos-13
            platform: macos
            arch: x64
            formats: "dmg"
          - os: ubuntu-24.04
            platform: linux
            arch: x64
            formats: "deb,appimage"
          - os: ubuntu-24.04-arm
            platform: linux
            arch: arm64
            formats: "deb,appimage"

    runs-on: ${{ matrix.os }}

    steps:
      - uses: actions/checkout@v4

      - name: Install Rust
        uses: dtolnay/rust-toolchain@stable
        with:
          targets: ${{ matrix.platform == 'macos' && (matrix.arch == 'arm64' && 'aarch64-apple-darwin' || 'x86_64-apple-darwin') || '' }}

      - name: Install cargo-packager
        run: cargo install cargo-packager --locked

      - name: Setup Node.js
        uses: actions/setup-node@v4
        with:
          node-version: '22'
          cache: 'npm'
          cache-dependency-path: frontend/package-lock.json

      - name: Generate icon assets (Windows)
        if: matrix.platform == 'windows'
        shell: pwsh
        run: ./desktop/scripts/generate-icon-assets.ps1

      - name: Prepare runtime (Windows)
        if: matrix.platform == 'windows'
        shell: pwsh
        run: ./desktop/scripts/prepare-runtime.ps1

      - name: Prepare runtime (Unix)
        if: matrix.platform != 'windows'
        run: bash desktop/scripts/prepare-runtime.sh

      - name: Build launcher (release)
        working-directory: desktop/launcher
        shell: bash
        run: |
          if [ "${{ matrix.platform }}" = "macos" ]; then
            if [ "${{ matrix.arch }}" = "arm64" ]; then
              cargo build --release --target aarch64-apple-darwin
            else
              cargo build --release --target x86_64-apple-darwin
            fi
          else
            cargo build --release
          fi

      - name: Package installers
        working-directory: desktop/launcher
        shell: bash
        run: |
          IFS=',' read -ra FORMATS <<< "${{ matrix.formats }}"
          for fmt in "${FORMATS[@]}"; do
            cargo packager --release --formats "$fmt"
          done

      - name: Install NSIS plugins (Windows)
        if: matrix.platform == 'windows'
        shell: pwsh
        run: |
          $nsisPlugins = "C:\Program Files (x86)\NSIS\Plugins\x86-unicode"
          Invoke-WebRequest "https://nsis.sourceforge.io/mediawiki/images/1/1e/NSISunzPlugin.zip" `
            -OutFile "$env:TEMP\nsisunz.zip"
          Expand-Archive "$env:TEMP\nsisunz.zip" -DestinationPath $nsisPlugins -Force

      - name: Build online installer (Windows)
        if: matrix.platform == 'windows'
        shell: pwsh
        run: |
          Copy-Item "desktop/launcher/target/release/peldrun-launcher.exe" "desktop/installer/"
          $version = "${{ github.ref_name }}" -replace '^v', ''
          (Get-Content "desktop/installer/online.nsi") `
            -replace '!define VERSION ".*"', "!define VERSION `"$version`"" `
            | Set-Content "desktop/installer/online.nsi"
          makensis "desktop/installer/online.nsi"
          Copy-Item "desktop/installer/PELDRUN-Setup-Online.exe" "desktop/launcher/dist/"

      - name: Create runtime bundle (Windows)
        if: matrix.platform == 'windows'
        shell: pwsh
        run: |
          $version = "${{ github.ref_name }}" -replace '^v', ''
          $bundle = "peldrun-runtime-$version.zip"
          Compress-Archive -Path "desktop/build/*" -DestinationPath "desktop/launcher/dist/$bundle"
          Write-Host "Created $bundle"

      - name: Upload artifacts
        uses: actions/upload-artifact@v4
        with:
          name: peldrun-${{ matrix.platform }}-${{ matrix.arch }}
          path: desktop/launcher/dist/*

  release:
    needs: build
    runs-on: ubuntu-latest
    steps:
      - uses: actions/download-artifact@v4
        with:
          path: artifacts

      - name: List artifacts
        run: find artifacts -type f

      - name: Create GitHub Release
        uses: softprops/action-gh-release@v2
        with:
          files: |
            artifacts/**/*.exe
            artifacts/**/*.msi
            artifacts/**/*.dmg
            artifacts/**/*.deb
            artifacts/**/*.AppImage
            artifacts/**/*.zip
          generate_release_notes: true
```

