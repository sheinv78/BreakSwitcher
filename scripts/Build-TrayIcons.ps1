#requires -Version 7.2
param([Parameter(Mandatory)][string]$OutputDirectory)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName PresentationCore,WindowsBase
$assets = Join-Path (Split-Path $PSScriptRoot -Parent) 'assets'
[void][IO.Directory]::CreateDirectory($OutputDirectory)
$sizes = 16,20,24,28,32,36,40,44,48,56,64

# Значки состоят только из залитых контуров SVG. WPF понимает команды атрибута d.
foreach ($name in 'tray-ru','tray-eng','tray-paused','tray-ru-paused','tray-eng-paused') {
    $badge = $name -in 'tray-ru-paused','tray-eng-paused'
    $source = if ($badge) { $name -replace '-paused$', '' } else { $name }
    [xml]$svg = Get-Content -LiteralPath (Join-Path $assets "$source.svg") -Raw -Encoding UTF8
    if ($svg.svg.viewBox -ne '0 0 64 64' -or !$svg.svg.path) { throw "Invalid icon: $name" }
    $drawing = [Windows.Media.DrawingVisual]::new()
    $context = $drawing.RenderOpen()
    $background = $true
    foreach ($path in $svg.svg.path) {
        $color = if (!$badge) { $path.fill } elseif ($background) { '#414D63' } else { '#FFFFFF' }
        $ink = [Windows.Media.SolidColorBrush]::new([Windows.Media.ColorConverter]::ConvertFromString($color))
        $geometry = [Windows.Media.Geometry]::Parse($path.d)
        if ($badge -and !$background) {
            $context.PushTransform([Windows.Media.TranslateTransform]::new(0,9))
        }
        $context.DrawGeometry($ink,$null,$geometry)
        if ($badge -and !$background) { $context.Pop() }
        $background = $false
    }
    if ($badge) {
        $gold = [Windows.Media.SolidColorBrush]::new([Windows.Media.ColorConverter]::ConvertFromString('#FFCA32'))
        $context.DrawGeometry($gold,$null,[Windows.Media.Geometry]::Parse('M20 4H28V18H20ZM36 4H44V18H36Z'))
    }
    $context.Close()
    $output = Join-Path $OutputDirectory "$name.ico"
    $writer = [IO.BinaryWriter]::new([IO.File]::Create($output))
    try {
        $writer.Write([uint16]0)
        $writer.Write([uint16]1)
        $writer.Write([uint16]$sizes.Length)
        $offset = 6 + 16 * $sizes.Length
        foreach ($size in $sizes) {
            # Каждый размер рисуем из исходного вектора, промежуточных растров нет.
            $drawing.Transform = [Windows.Media.ScaleTransform]::new($size / 64,$size / 64)
            $bitmap = [Windows.Media.Imaging.RenderTargetBitmap]::new($size,$size,96,96,[Windows.Media.PixelFormats]::Pbgra32)
            $bitmap.Render($drawing)
            $encoder = [Windows.Media.Imaging.PngBitmapEncoder]::new()
            $encoder.Frames.Add([Windows.Media.Imaging.BitmapFrame]::Create($bitmap))
            $stream = [IO.MemoryStream]::new()
            $encoder.Save($stream)
            $writer.Write([byte[]]@($size,$size,0,0,1,0,32,0))
            $writer.Write([int]$stream.Length)
            $writer.Write([int]$offset)
            $next = $writer.BaseStream.Position
            $writer.BaseStream.Position = $offset
            $stream.WriteTo($writer.BaseStream)
            $offset += $stream.Length
            $writer.BaseStream.Position = $next
            $stream.Dispose()
        }
    } finally { $writer.Dispose() }
}
