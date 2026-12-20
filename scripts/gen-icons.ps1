$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing

$root = Split-Path -Parent $PSScriptRoot
$assetsDir = Join-Path $root "assets"
New-Item -ItemType Directory -Force -Path $assetsDir | Out-Null

function New-YtmBitmap {
    param([int]$Size)

    $bmp = New-Object System.Drawing.Bitmap($Size, $Size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)

    $margin = [float]($Size * 0.04)
    $outerSize = [float]($Size - $margin * 2.0)

    # Outer red circle (#FF0033)
    $redBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 255, 0, 51))
    $g.FillEllipse($redBrush, $margin, $margin, $outerSize, $outerSize)
    $redBrush.Dispose()

    # Crisp white inner ring
    $ringRadius = [float]($outerSize * 0.30)
    $ringStroke = [math]::Max(1.0, [float]($Size * 0.045))
    $cx = [float]($Size / 2.0)
    $cy = [float]($Size / 2.0)
    $whitePen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(255, 255, 255, 255), $ringStroke)
    $g.DrawEllipse($whitePen, $cx - $ringRadius, $cy - $ringRadius, $ringRadius * 2.0, $ringRadius * 2.0)
    $whitePen.Dispose()

    # Centered white play triangle (slightly shifted right for optical balance)
    $triH = [float]($ringRadius * 0.92)
    $triW = [float]($triH * 0.86)
    $tx = $cx - $triW * 0.38
    $pts = [System.Drawing.PointF[]]@(
        (New-Object System.Drawing.PointF($tx, [float]($cy - $triH * 0.5))),
        (New-Object System.Drawing.PointF($tx, [float]($cy + $triH * 0.5))),
        (New-Object System.Drawing.PointF([float]($tx + $triW), $cy))
    )
    $whiteBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::White)
    $g.FillPolygon($whiteBrush, $pts)
    $whiteBrush.Dispose()

    $g.Dispose()
    return $bmp
}

function Get-PngBytes {
    param([int]$Size)
    $bmp = New-YtmBitmap -Size $Size
    $ms = New-Object System.IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    $bytes = $ms.ToArray()
    $ms.Dispose()
    return ,$bytes
}

# Save MSIX PNG logos
[System.IO.File]::WriteAllBytes((Join-Path $assetsDir "Square44x44Logo.png"), (Get-PngBytes -Size 44))
[System.IO.File]::WriteAllBytes((Join-Path $assetsDir "Square150x150Logo.png"), (Get-PngBytes -Size 150))
[System.IO.File]::WriteAllBytes((Join-Path $assetsDir "StoreLogo.png"), (Get-PngBytes -Size 50))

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
    $bw.Write($dim)                       # Width
    $bw.Write($dim)                       # Height
    $bw.Write([byte]0)                    # ColorCount
    $bw.Write([byte]0)                    # Reserved
    $bw.Write([uint16]1)                  # Planes
    $bw.Write([uint16]32)                 # BitCount
    $bw.Write([uint32]$f.Bytes.Length)    # BytesInRes
    $bw.Write($offset)                    # ImageOffset
    $offset += [uint32]$f.Bytes.Length
}

foreach ($f in $frames) {
    $raw = [byte[]]$f.Bytes
    $bw.Write($raw)
}

$bw.Flush()
$bw.Dispose()
$fs.Dispose()

Get-ChildItem $assetsDir -Include *.png, *.ico -Recurse | Select-Object Name, Length
