# desktop/scripts/prepare-runtime.ps1
# Prepares runtime resources for the PELDRUN launcher on Windows.
# Run from anywhere; paths are resolved relative to this script.

$ErrorActionPreference = "Stop"

# Project root is two levels above this script (scripts/ -> desktop/ -> root).
$projectRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$build = Join-Path $projectRoot "desktop\build"
$envDir = Join-Path $build "env"
New-Item -ItemType Directory -Force -Path $envDir | Out-Null

Write-Host "Project root : $projectRoot"
Write-Host "Build dir    : $build"

# --- Python (embeddable) ---
$pythonDir = Join-Path $envDir "python"
if (-not (Test-Path $pythonDir)) {
    Write-Host "Downloading embeddable Python..."
    $pyVersion = "3.12.4"
    $pyUrl = "https://www.python.org/ftp/python/$pyVersion/python-$pyVersion-embed-amd64.zip"
    $pyZip = Join-Path $envDir "python.zip"
    Invoke-WebRequest -Uri $pyUrl -OutFile $pyZip
    Expand-Archive -Path $pyZip -DestinationPath $pythonDir -Force
    Remove-Item $pyZip
    $pth = Join-Path $pythonDir "python312._pth"
    if (Test-Path $pth) {
        (Get-Content $pth) -replace '#import site', 'import site' | Set-Content $pth
    }
}

# --- Node.js ---
$nodeDir = Join-Path $envDir "node"
if (-not (Test-Path $nodeDir)) {
    Write-Host "Downloading Node.js..."
    $nodeVersion = "22.4.0"
    $nodeUrl = "https://nodejs.org/dist/v$nodeVersion/node-v$nodeVersion-win-x64.zip"
    $nodeZip = Join-Path $envDir "node.zip"
    Invoke-WebRequest -Uri $nodeUrl -OutFile $nodeZip
    Expand-Archive -Path $nodeZip -DestinationPath $envDir -Force
    Move-Item (Join-Path $envDir "node-v$nodeVersion-win-x64") $nodeDir -Force
    Remove-Item $nodeZip
}

# --- Frontend standalone ---
$frontendSrc = Join-Path $projectRoot "frontend"
$frontendOut = Join-Path $build "frontend-standalone"
if (-not (Test-Path $frontendOut)) {
    Write-Host "Building frontend standalone..."
    if (-not (Test-Path $frontendSrc)) {
        throw "Frontend source not found at $frontendSrc"
    }
    Push-Location $frontendSrc
    npm ci
    npm run build
    Pop-Location
    New-Item -ItemType Directory -Force -Path $frontendOut | Out-Null
    Copy-Item -Path (Join-Path $frontendSrc ".next\standalone\*") -Destination $frontendOut -Recurse -Force
    if (Test-Path (Join-Path $frontendSrc ".next\static")) {
        Copy-Item -Path (Join-Path $frontendSrc ".next\static") -Destination (Join-Path $frontendOut ".next\static") -Recurse -Force
    }
    if (Test-Path (Join-Path $frontendSrc "public")) {
        Copy-Item -Path (Join-Path $frontendSrc "public") -Destination (Join-Path $frontendOut "public") -Recurse -Force
    }
}

Write-Host "Runtime preparation complete."
