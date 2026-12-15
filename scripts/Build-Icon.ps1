#requires -Version 7.2
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$assets = Join-Path (Split-Path $PSScriptRoot -Parent) 'assets'

function Draw-Arrows($Graphics, $Gold, $Size) {
    $inset = if ($Size -le 24) { 2 } else { 0 }
    foreach ($sign in 1,-1) {
        $arrow = foreach ($point in @(@(19,(28-$inset)), @(63,(28-$inset)), @(56,20), @(62,14), @(81,33), @(62,52), @(56,46), @(63,(38+$inset)), @(19,(38+$inset)))) {
            [Drawing.PointF]::new((50+$sign*($point[0]-50)), (50+$sign*($point[1]-50)))
        }
        $Graphics.FillPolygon($Gold, [Drawing.PointF[]]$arrow)
    }
}

function Write-IconSet([string]$Name, [int[]]$Sizes) {
    $images = [Collections.Generic.List[byte[]]]::new()
    foreach ($size in $Sizes) {
        $bitmap = [Drawing.Bitmap]::new($size, $size)
        $graphics = [Drawing.Graphics]::FromImage($bitmap)
        $graphics.SmoothingMode = 'AntiAlias'
        $graphics.PixelOffsetMode = 'HighQuality'
        $graphics.ScaleTransform($size / 100, $size / 100)
        $path = [Drawing.Drawing2D.GraphicsPath]::new()
        $path.AddArc(0, 0, 42, 42, 180, 90)
        $path.AddArc(58, 0, 42, 42, 270, 90)
        $path.AddArc(58, 58, 42, 42, 0, 90)
        $path.AddArc(0, 58, 42, 42, 90, 90)
        $path.CloseFigure()
        $bounds = [Drawing.Rectangle]::new(0, 0, 100, 100)
        $blue = [Drawing.Drawing2D.LinearGradientBrush]::new($bounds, [Drawing.Color]::FromArgb(0,93,255), [Drawing.Color]::FromArgb(0,27,137), 65.0)
        $gold = [Drawing.Drawing2D.LinearGradientBrush]::new($bounds, [Drawing.Color]::FromArgb(255,224,95), [Drawing.Color]::FromArgb(255,173,12), 55.0)
        $graphics.FillPath($blue,$path)
        Draw-Arrows $graphics $gold $size
        $stream = [IO.MemoryStream]::new()
        $bitmap.Save($stream,[Drawing.Imaging.ImageFormat]::Png)
        $images.Add($stream.ToArray())
        foreach ($item in $graphics,$path,$blue,$gold,$bitmap,$stream) { $item.Dispose() }
    }
    [IO.File]::WriteAllBytes((Join-Path $assets "$Name.png"), $images[-1])
    $writer = [IO.BinaryWriter]::new([IO.File]::Create((Join-Path $assets "$Name.ico")))
    try {
        $writer.Write([uint16]0)
        $writer.Write([uint16]1)
        $writer.Write([uint16]$Sizes.Length)
        $offset = 6 + 16 * $Sizes.Length
        for ($i = 0; $i -lt $Sizes.Length; $i++) {
            $s = $Sizes[$i] % 256
            $writer.Write([byte[]]@($s,$s,0,0,1,0,32,0))
            $writer.Write([int]$images[$i].Length)
            $writer.Write([int]$offset)
            $offset += $images[$i].Length
        }
        foreach ($image in $images) { $writer.Write($image) }
    } finally { $writer.Dispose() }
}

Write-IconSet 'breakswitcher' (16,20,24,32,40,48,64,128,256)
