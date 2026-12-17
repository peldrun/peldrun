# desktop/scripts/generate-icon-assets.ps1
# Generates the complete icon asset set for all target platforms from
# desktop/launcher/icon.ico. Requires Windows PowerShell 5+.
# Produces PNG variants (Windows store / Linux), the ICNS iconset bundle
# (macOS; requires iconutil on macOS to finalize), and a fallback SVG.

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing

$projectRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$sourceIco = Join-Path $projectRoot "desktop\launcher\icon.ico"
$assetsDir = Join-Path $projectRoot "desktop\assets\icons"

New-Item -ItemType Directory -Force -Path $assetsDir | Out-Null

if (-not (Test-Path $sourceIco)) {
    throw "Source icon not found: $sourceIco"
}

Write-Host "Source : $sourceIco"
Write-Host "Output : $assetsDir"

$source = [System.Drawing.Image]::FromFile($sourceIco)

function Save-Png {
    param([int]$Size, [string]$Name)
    $bmp = New-Object System.Drawing.Bitmap($Size, $Size)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.SmoothingMode     = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
    $g.PixelOffsetMode   = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)
    $g.DrawImage($source, 0, 0, $Size, $Size)
    $bmp.Save((Join-Path $assetsDir $Name), [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose()
    $bmp.Dispose()
    Write-Host "  saved $Name (${Size}x${Size})"
}

Write-Host "Generating PNG assets..."
foreach ($s in 16, 24, 32, 48, 64, 128, 256, 512, 1024) {
    Save-Png -Size $s -Name "icon-$s.png"
}

# Master icons consumed directly by packaging targets.
Copy-Item (Join-Path $assetsDir "icon-256.png") (Join-Path $assetsDir "icon.png")      -Force
Copy-Item (Join-Path $assetsDir "icon-32.png")  (Join-Path $assetsDir "tray-icon.png") -Force
Copy-Item $sourceIco                            (Join-Path $assetsDir "icon.ico")       -Force

# --- macOS .iconset bundle (final .icns requires iconutil on macOS) -------
$iconsetDir = Join-Path $assetsDir "icon.iconset"
New-Item -ItemType Directory -Force -Path $iconsetDir | Out-Null

$iconsetEntries = @(
    @{ name = "icon_16x16.png";     size = 16   },
    @{ name = "icon_16x16@2x.png";  size = 32   },
    @{ name = "icon_32x32.png";     size = 32   },
    @{ name = "icon_32x32@2x.png";  size = 64   },
    @{ name = "icon_128x128.png";   size = 128  },
    @{ name = "icon_128x128@2x.png"; size = 256 },
    @{ name = "icon_256x256.png";   size = 256  },
    @{ name = "icon_256x256@2x.png"; size = 512 },
    @{ name = "icon_512x512.png";   size = 512  },
    @{ name = "icon_512x512@2x.png"; size = 1024 }
)
foreach ($e in $iconsetEntries) {
    $src = Join-Path $assetsDir ("icon-" + $e.size + ".png")
    Copy-Item $src (Join-Path $iconsetDir $e.name) -Force
}

# Finalize .icns when running on macOS (where iconutil exists).
$iconutil = Get-Command iconutil -ErrorAction SilentlyContinue
if ($iconutil) {
    Push-Location $assetsDir
    try {
        & iconutil -c icns icon.iconset
        Write-Host "  saved icon.icns (via iconutil)"
    } finally {
        Pop-Location
    }
} else {
    Write-Host "  icon.icns NOT finalized (iconutil only present on macOS)."
    Write-Host "  On a Mac, run:  cd `"$assetsDir`"; iconutil -c icns icon.iconset"
    Write-Host "  Or with ImageMagick:  magick icon-256.png icon.icns"
}

# --- Fallback SVG wrapper around the largest PNG --------------------------
# Production should replace this with a designer-provided vector source.
$svgPath = Join-Path $assetsDir "splash-logo.svg"
$pngPath = Join-Path $assetsDir "icon-512.png"
$b64 = [Convert]::ToBase64String([System.IO.File]::ReadAllBytes($pngPath))
$svg = @"
<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"
     viewBox="0 0 512 512" width="512" height="512">
  <image href="data:image/png;base64,$b64" width="512" height="512"/>
</svg>
"@
Set-Content -Path $svgPath -Value $svg -Encoding UTF8
Write-Host "  saved splash-logo.svg (embedded PNG fallback)"

$source.Dispose()
Write-Host ""
Write-Host "Done. Assets in: $assetsDir"
Write-Host "Files generated:"
Get-ChildItem $assetsDir -File | Sort-Object Name | ForEach-Object {
    Write-Host ("  - {0}  ({1:N0} bytes)" -f $_.Name, $_.Length)
}
