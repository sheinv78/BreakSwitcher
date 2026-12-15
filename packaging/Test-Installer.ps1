#requires -Version 7.2
param([string]$PreviousInstaller)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$version = (Get-Item -LiteralPath "$root\dist\BreakSwitcher.exe").VersionInfo.FileVersion
$installer = Join-Path $root "dist\BreakSwitcher-$version-win-x64-setup.exe"
$work = Join-Path $root ('target\install-test-' + [guid]::NewGuid().ToString('N'))
$dir = Join-Path $work 'Test installation'
$entry = Join-Path $dir 'BreakSwitcher.exe'
$marker = Join-Path $dir 'updates.enabled'
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\BreakSwitcher_is1'
$start = Join-Path ([Environment]::GetFolderPath('Programs')) 'BreakSwitcher.lnk'
$login = Join-Path ([Environment]::GetFolderPath('Startup')) 'BreakSwitcher.lnk'
if ((Test-Path $key) -or (Test-Path -LiteralPath $start) -or (Test-Path -LiteralPath $login) -or
    (Get-Process -Name BreakSwitcher -ErrorAction SilentlyContinue)) {
    throw 'Проверка требует чистого профиля без установленного BreakSwitcher и его ярлыков.'
}
$first = $PreviousInstaller ? (Resolve-Path -LiteralPath $PreviousInstaller).Path : $installer
foreach ($path in $first,$installer,"$root\dist\BreakSwitcher.exe") {
    if ((Get-FileHash -LiteralPath $path).Hash -ne (Get-Content -LiteralPath "$path.sha256" -First 1).Split(' ')[0]) {
        throw "Контрольная сумма не совпала с файлом $path"
    }
}
function Invoke-Package([string]$File, [string]$Options, [string]$Phase, [switch]$ShouldFail) {
    $argsLine = "/SP- /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG=""$work\$Phase.log"" $Options"
    $proc = Start-Process -FilePath $File -ArgumentList $argsLine -WindowStyle Hidden -PassThru -Wait:($Phase -eq 'uninstall')
    if (!$proc.WaitForExit(30000)) { throw "Превышено время ожидания $Phase" }
    if (($proc.ExitCode -ne 0) -ne $ShouldFail.IsPresent) { throw "Этап $Phase завершился с кодом $($proc.ExitCode). Журнал в $work" }
    Write-Output "$Phase OK"
}
function Confirm-Options([bool]$AutoStart, [bool]$Updates, [switch]$Running) {
    if ((Get-ItemPropertyValue $key InstallLocation).TrimEnd('\') -ne $dir) { throw 'Неверная папка установки.' }
    if ((Test-Path -LiteralPath $marker) -ne $Updates) { throw 'Неверное состояние обновлений.' }
    if ((Test-Path -LiteralPath $login) -ne $AutoStart) { throw 'Неверное состояние автозапуска.' }
    $links = @($start)
    if ($AutoStart) { $links += $login }
    foreach ($item in $links) {
        if ((New-Object -ComObject WScript.Shell).CreateShortcut($item).TargetPath -ne $entry) { throw "Неверный путь ярлыка $item" }
    }
    if (!$Running -and (Get-Process -Name BreakSwitcher -ErrorAction SilentlyContinue)) { throw 'Неожиданный запуск в тихом режиме.' }
}
[void][IO.Directory]::CreateDirectory($work)
try {
    Invoke-Package $first "/DIR=""$dir""" 'install'
    Confirm-Options $false $true
    Invoke-Package $first '/TASKS="autostart,updates"' 'settings'
    Confirm-Options $true $true
    if ($PreviousInstaller) {
        # Проверяем перезапуск с локальной поставкой. Пропускаем запрос к GitHub на время теста.
        [IO.File]::WriteAllBytes((Join-Path $dir 'last-check'), [byte[]]@())
        $old = Start-Process -FilePath $entry -WindowStyle Hidden -PassThru
        Start-Sleep -Milliseconds 1000
        if ($old.HasExited) {throw 'Предыдущая версия не запущена.'}
        Invoke-Package $installer '/AUTOUPDATE=1' 'upgrade'
        Confirm-Options $true $true -Running
        if (!$old.WaitForExit(3000)) {throw 'Предыдущая версия не закрылась.'}
        Start-Sleep -Milliseconds 800
        $new = Get-Process -Name BreakSwitcher -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $entry }
        if (!$new -or $new.Id -eq $old.Id -or $new.MainModule.FileVersionInfo.FileVersion -ne $version) {
            throw 'Установщик не перезапустил новую версию.'
        }
        Write-Output 'restart OK'
        Invoke-Package $first '' 'downgrade' -ShouldFail
    }
    if ((Get-FileHash -LiteralPath $entry).Hash -ne (Get-FileHash -LiteralPath "$root\dist\BreakSwitcher.exe").Hash) {
        throw 'После обновления установлен другой файл.'
    }
    Invoke-Package $installer '/AUTOUPDATE=1' 'same-version' -ShouldFail
    Invoke-Package $installer '/TASKS=""' 'disable'
    Confirm-Options $false $false
    Invoke-Package $installer '' 'reinstall'
    Confirm-Options $false $false
} finally {
    $uninstaller = Join-Path $dir 'unins000.exe'
    if (Test-Path -LiteralPath $uninstaller) { Invoke-Package $uninstaller '' 'uninstall' }
}
if ((Test-Path $key) -or (Test-Path -LiteralPath $start) -or (Test-Path -LiteralPath $login) -or (Test-Path -LiteralPath $dir)) {
    throw "Остались следы установки. Журналы в $work"
}
Write-Output "Проверена установка и удаление $version. Журналы в $work"
