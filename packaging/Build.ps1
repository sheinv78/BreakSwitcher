#requires -Version 7.2
param([string]$Compiler, [switch]$SkipBuild)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
if (!$Compiler) {
    $Compiler = @(
        (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
        "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
        "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
    ) | Where-Object { $_ -and (Test-Path -LiteralPath $_ -PathType Leaf) } | Select-Object -First 1
}
if (!$Compiler) {throw 'Нужен Inno Setup 6.5.2 или новее. Укажите путь к ISCC.exe в параметре -Compiler.'}
Push-Location $root
try {
    if (!$SkipBuild) {
        # Скрываем абсолютные пути профиля и рабочего каталога в диагностических строках Rust.
        $flags = ConvertTo-Json -Compress -InputObject @("--remap-path-prefix=$HOME=/user","--remap-path-prefix=$root=/project")
        cargo --config "target.x86_64-pc-windows-msvc.rustflags=$flags" build --release --locked
        if ($LASTEXITCODE) { throw 'Сборка приложения не удалась.' }
    }
    $version = (Get-Item -LiteralPath target\release\BreakSwitcher.exe).VersionInfo.FileVersion
    if ($version -notmatch '^\d+\.\d+\.\d+$' -or !(Select-String -LiteralPath Cargo.toml -SimpleMatch "version = ""$version""" -Quiet)) {
        throw 'Версия программы не совпала с Cargo.toml.'
    }
    $dist = Join-Path $root 'dist'
    [void][IO.Directory]::CreateDirectory($dist)
    & $Compiler /Qp "/DAppVersion=$version" "/DPayload=$root\target\release" "/O$dist" "$PSScriptRoot\windows.iss"
    if ($LASTEXITCODE) {throw 'Ошибка компиляции установщика.'}
    Copy-Item -LiteralPath target\release\BreakSwitcher.exe -Destination $dist
    foreach ($name in "BreakSwitcher-$version-win-x64-setup.exe",'BreakSwitcher.exe') {
        $file = Join-Path $dist $name
        $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
        "$hash  $name" | Set-Content -LiteralPath "$file.sha256" -Encoding ascii
        Write-Output "$file  $hash"
    }
} finally { Pop-Location }
