# desktop/scripts/generate-installer-images.ps1
# Generates the BMP assets used by the NSIS installer UI.
# Uses System.Drawing to compose the images from the application icon
# and the PELDRUN color palette.

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing

$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$iconPath = Join-Path $root "desktop\launcher\icon.ico"
$outDir = Join-Path $root "desktop\installer"
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

if (-not (Test-Path $iconPath)) {
    throw "Icon not found: $iconPath"
}

function New-Bitmap($width, $height, $bgColor) {
    $bmp = New-Object System.Drawing.Bitmap($width, $height)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.Clear($bgColor)
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    return @{ Bitmap = $bmp; Graphics = $g }
}

$bgColor = [System.Drawing.Color]::FromArgb(0x1B, 0x19, 0x16)
$accentColor = [System.Drawing.Color]::FromArgb(0x54, 0xA6, 0xFF)

# --- header.bmp (150 x 57) ---
$h = New-Bitmap 150 57 $bgColor
$icon = [System.Drawing.Image]::FromFile($iconPath)
$h.Graphics.DrawImage($icon, 8, 8, 40, 40)
$font = New-Object System.Drawing.Font("Segoe UI", 11, [System.Drawing.FontStyle]::Bold)
$brush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(0xF7, 0xF5, 0xF2))
$h.Graphics.DrawString("PELDRUN", $font, $brush, 54, 16)
$h.Bitmap.Save((Join-Path $outDir "header.bmp"), [System.Drawing.Imaging.ImageFormat]::Bmp)
$h.Graphics.Dispose(); $h.Bitmap.Dispose(); $icon.Dispose()

# --- welcome.bmp (164 x 314) ---
$w = New-Bitmap 164 314 $bgColor
$icon = [System.Drawing.Image]::FromFile($iconPath)
$w.Graphics.DrawImage($icon, 32, 90, 100, 100)
$pen = New-Object System.Drawing.Pen($accentColor, 2)
$w.Graphics.DrawLine($pen, 20, 210, 144, 210)
$font2 = New-Object System.Drawing.Font("Segoe UI", 10, [System.Drawing.FontStyle]::Bold)
$font3 = New-Object System.Drawing.Font("Segoe UI", 8, [System.Drawing.FontStyle]::Regular)
$w.Graphics.DrawString("PELDRUN", $font2, $brush, 42, 220)
$w.Graphics.DrawString("Desktop Environment", $font3, $brush, 26, 240)
$w.Bitmap.Save((Join-Path $outDir "welcome.bmp"), [System.Drawing.Imaging.ImageFormat]::Bmp)
$w.Graphics.Dispose(); $w.Bitmap.Dispose(); $icon.Dispose()

Write-Host "Generated header.bmp and welcome.bmp in $outDir"
