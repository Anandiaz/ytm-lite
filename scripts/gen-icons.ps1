$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing

$root = Split-Path -Parent $PSScriptRoot
$assetsDir = Join-Path $root "assets"
$sourcePath = Join-Path $assetsDir "icon-source.png"
if (-not (Test-Path $sourcePath)) {
    Write-Error "Missing source icon: $sourcePath"
    exit 1
}

$sourceImg = [System.Drawing.Image]::FromFile($sourcePath)

function New-ResizedBitmap {
    param([int]$Size)

    $bmp = New-Object System.Drawing.Bitmap($Size, $Size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CompositingMode = [System.Drawing.Drawing2D.CompositingMode]::SourceCopy
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)

    $attr = New-Object System.Drawing.Imaging.ImageAttributes
    $attr.SetWrapMode([System.Drawing.Drawing2D.WrapMode]::TileFlipXY)
    $destRect = New-Object System.Drawing.Rectangle(0, 0, $Size, $Size)
    $g.DrawImage($sourceImg, $destRect, 0, 0, $sourceImg.Width, $sourceImg.Height, [System.Drawing.GraphicsUnit]::Pixel, $attr)

    $attr.Dispose()
    $g.Dispose()
    return $bmp
}

function Get-PngBytes {
    param([int]$Size)
    $bmp = New-ResizedBitmap -Size $Size
    $ms = New-Object System.IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    $bytes = $ms.ToArray()
    $ms.Dispose()
    return ,$bytes
}

# Save MSIX PNG logos
[System.IO.File]::WriteAllBytes((Join-Path $assetsDir "Square44x44Logo.png"), [byte[]](Get-PngBytes -Size 44))
[System.IO.File]::WriteAllBytes((Join-Path $assetsDir "Square150x150Logo.png"), [byte[]](Get-PngBytes -Size 150))
[System.IO.File]::WriteAllBytes((Join-Path $assetsDir "StoreLogo.png"), [byte[]](Get-PngBytes -Size 50))

# Save raw 32x32 RGBA bytes for embedding in Rust (window, taskbar, tray icons)
$bmp32 = New-ResizedBitmap -Size 32
$rgba = New-Object byte[] (32 * 32 * 4)
$idx = 0
for ($y = 0; $y -lt 32; $y++) {
    for ($x = 0; $x -lt 32; $x++) {
        $c = $bmp32.GetPixel($x, $y)
        $rgba[$idx] = $c.R
        $rgba[$idx + 1] = $c.G
        $rgba[$idx + 2] = $c.B
        $rgba[$idx + 3] = $c.A
        $idx += 4
    }
}
$bmp32.Dispose()
[System.IO.File]::WriteAllBytes((Join-Path $assetsDir "icon-32.rgba"), $rgba)

# Build multi-size PNG-in-ICO (16, 32, 48, 256)
$sizes = @(16, 32, 48, 256)
$frames = @()
foreach ($s in $sizes) {
    $frames += [PSCustomObject]@{
        Size  = $s
        Bytes = (Get-PngBytes -Size $s)
    }
}

$icoPath = Join-Path $assetsDir "icon.ico"
$fs = New-Object System.IO.FileStream($icoPath, [System.IO.FileMode]::Create)
$bw = New-Object System.IO.BinaryWriter($fs)

# ICONDIR header (6 bytes)
$bw.Write([uint16]0)             # Reserved
$bw.Write([uint16]1)             # Type (1 = ICON)
$bw.Write([uint16]$frames.Count) # Image count

$offset = [uint32](6 + 16 * $frames.Count)
foreach ($f in $frames) {
    $dim = if ($f.Size -ge 256) { [byte]0 } else { [byte]$f.Size }
    $raw = [byte[]]$f.Bytes
    $bw.Write($dim)                    # Width
    $bw.Write($dim)                    # Height
    $bw.Write([byte]0)                 # ColorCount
    $bw.Write([byte]0)                 # Reserved
    $bw.Write([uint16]1)               # Planes
    $bw.Write([uint16]32)              # BitCount
    $bw.Write([uint32]$raw.Length)     # BytesInRes
    $bw.Write($offset)                 # ImageOffset
    $offset += [uint32]$raw.Length
}

foreach ($f in $frames) {
    $raw = [byte[]]$f.Bytes
    $bw.Write($raw)
}

$bw.Flush()
$bw.Dispose()
$fs.Dispose()
$sourceImg.Dispose()

Get-ChildItem $assetsDir -Include *.png, *.ico, *.rgba -Recurse | Select-Object Name, Length
