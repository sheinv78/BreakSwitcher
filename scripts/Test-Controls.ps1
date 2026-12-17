#requires -Version 7.2
# Проверяем только собственный скрытый диалог переносной копии.
param([switch]$SavePreview)
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class ControlTest {
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string cls, string title);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint process);
    [DllImport("user32.dll")] public static extern IntPtr GetWindow(IntPtr hwnd, uint cmd);
    [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr hwnd, int id);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr hwnd, System.Text.StringBuilder text, int length);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr hwnd, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern bool RegisterHotKey(IntPtr hwnd, int id, uint modifiers, uint key);
    [DllImport("user32.dll")] public static extern bool UnregisterHotKey(IntPtr hwnd, int id);
    [DllImport("user32.dll")] public static extern IntPtr GetWindowLongPtrW(IntPtr hwnd, int index);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hwnd, IntPtr dc, uint flags);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, [Out] int[] rect);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hwnd, IntPtr after, int x, int y, int w, int h, uint flags);
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int index);
}
"@
function Wait-ControlState([scriptblock]$Check, [string]$Failure) {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    do {
        if (& $Check) { return }
        Start-Sleep -Milliseconds 30
    } while (!$proc.HasExited -and $watch.ElapsedMilliseconds -lt 5000)
    throw $Failure
}
function Test-Owner([IntPtr]$Handle) {
    $owner = [uint32]0
    [void][ControlTest]::GetWindowThreadProcessId($Handle,[ref]$owner)
    $Handle -ne 0 -and $owner -eq $proc.Id
}
function Get-Label([int]$Id) {
    $text = [Text.StringBuilder]::new(128)
    [void][ControlTest]::GetWindowText([ControlTest]::GetDlgItem($dialog,$Id),$text,$text.Capacity)
    $text.ToString()
}
function Invoke-TestButton([int]$Id) {
    $button = [ControlTest]::GetDlgItem($dialog,$Id)
    if (!(Test-Owner $button) -or ![ControlTest]::PostMessageW($button,0xF5,0,0)) {
        throw 'Не удалось нажать кнопку тестового экземпляра.'
    }
}
function Assert-ControlState([string]$Status, [string]$Action, [bool]$Paused) {
    Wait-ControlState {
        $icon = [ControlTest]::GetWindowLongPtrW($tray,-21).ToInt64()
        $icon -in 1..6 -and ($icon -gt 3) -eq $Paused -and (Get-Label 101) -eq $Status -and
            (Get-Label 103) -eq $Action -and (Get-Label 104) -eq 'Выход'
    } "Неверный значок или состояние панели. Ожидалось «$Status»."
    $free = [ControlTest]::RegisterHotKey(0,700,0x4000,0x13)
    if ($free) { [void][ControlTest]::UnregisterHotKey(0,700) }
    if ($free -ne $Paused) { throw 'Состояние Pause/Break не соответствует панели.' }
    Write-Output "$Status · $Action · Выход · Pause/Break free = $free"
    if ($SavePreview) {
        Add-Type -AssemblyName System.Drawing
        $rect = [int[]]::new(4)
        if (![ControlTest]::GetWindowRect($dialog,$rect)) { throw 'Нет размеров окна.' }
        $image = [Drawing.Bitmap]::new(($rect[2]-$rect[0]),($rect[3]-$rect[1]),[Drawing.Imaging.PixelFormat]::Format24bppRgb)
        $graphics = [Drawing.Graphics]::FromImage($image)
        $dc = $graphics.GetHdc()
        # Для отрисовки размещаем окно за левой границей всех мониторов без активации.
        $left = [ControlTest]::GetSystemMetrics(76) - $image.Width - 32
        try {
            if (![ControlTest]::SetWindowPos($dialog,0,$left,0,0,0,0x55)) {throw 'Ошибка размещения панели.'}
            if (![ControlTest]::PrintWindow($dialog,$dc,0)) {throw 'Ошибка отрисовки панели.'}
        } finally {
            [void][ControlTest]::SetWindowPos($dialog,0,0,0,0,0,0x97)
            $graphics.ReleaseHdc($dc)
            $graphics.Dispose()
        }
        try { $image.Save((Join-Path $PSScriptRoot "..\target\panel-$Paused.png"),[Drawing.Imaging.ImageFormat]::Png) }
        finally { $image.Dispose() }
    }
}

$exe = Get-Item (Join-Path $PSScriptRoot '..\dist\BreakSwitcher.exe')
if (Get-Process -Name BreakSwitcher -ErrorAction SilentlyContinue) {throw 'Для проверки нужна свободная горячая клавиша.'}
if (Test-Path (Join-Path $exe.Directory 'updates.enabled')) {throw 'Нужна переносная копия.'}
$title = "BreakSwitcher $($exe.VersionInfo.FileVersion)"
$proc = Start-Process -FilePath $exe.FullName -PassThru -WindowStyle Hidden
try {
    Wait-ControlState { Test-Owner ([ControlTest]::FindWindow('#32770',$title)) } 'Нет диалога с версией программы.'
    $dialog = [ControlTest]::FindWindow('#32770',$title)
    $tray = [ControlTest]::FindWindow('BreakSwitcher.Tray',$exe.FullName)
    if (!(Test-Owner $tray) -or [ControlTest]::GetWindow($dialog,4) -ne $tray -or [ControlTest]::IsWindowVisible($dialog)) {
        throw 'Неверный владелец диалога или окно показано при запуске.'
    }
    Assert-ControlState 'Работает' 'Пауза' $false
    Invoke-TestButton 103
    Assert-ControlState 'На паузе' 'Запустить' $true
    Invoke-TestButton 103
    Assert-ControlState 'Работает' 'Пауза' $false
    Invoke-TestButton 104
    if (!$proc.WaitForExit(4000) -or $proc.ExitCode -ne 0) {throw 'Ошибка выхода через кнопку.'}
    Write-Output "$title · exit OK"
} finally {
    if (!$proc.HasExited) {
        $window = [ControlTest]::FindWindow('BreakSwitcher.Tray',$exe.FullName)
        if (Test-Owner $window) {
            [void][ControlTest]::PostMessageW($window,0x10,0,0)
            [void]$proc.WaitForExit(3000)
        }
    }
}
