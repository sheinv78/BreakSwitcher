#requires -Version 7.2
# Проверяем только собственный скрытый диалог переносной копии.
param([switch]$SavePreview, [switch]$TestRecording)
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class ControlTest {
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string cls, string title);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint process);
    [DllImport("user32.dll")] public static extern IntPtr GetWindow(IntPtr hwnd, uint cmd);
    [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr hwnd, int id);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr SendMessageTimeout(IntPtr hwnd, uint msg, int size, System.Text.StringBuilder text, uint flags, uint timeout, out IntPtr result);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern short GetAsyncKeyState(int key);
    [DllImport("user32.dll")] public static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
    [DllImport("user32.dll")] public static extern bool GetGUIThreadInfo(uint thread, [In,Out] IntPtr[] info);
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
    $result = [IntPtr]::Zero
    [void][ControlTest]::SendMessageTimeout([ControlTest]::GetDlgItem($dialog,$Id),0x0d,$text.Capacity,$text,2,500,[ref]$result)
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

function Test-ShortcutField {
    $field = [ControlTest]::GetDlgItem($dialog,115)
    $info = [IntPtr[]]::new(9)
    $info[0] = 72
    (Test-Owner $field) -and [ControlTest]::GetForegroundWindow() -eq $dialog -and
        [ControlTest]::GetGUIThreadInfo(0,$info) -and $info[2] -eq $field
}
function Test-RecordedShortcut {
    [void][ControlTest]::PostMessageW($tray,0x111,105,0)
    Wait-ControlState { [ControlTest]::IsWindowVisible($dialog) } 'Панель не открылась.'
    if ([ControlTest]::GetForegroundWindow() -ne $dialog) {
        [void][ControlTest]::SetWindowPos($dialog,-1,0,0,0,0,0x43)
        [void](New-Object -ComObject WScript.Shell).AppActivate($title)
        [void][ControlTest]::SetForegroundWindow($dialog)
    }
    if ([ControlTest]::GetForegroundWindow() -ne $dialog) {
        Add-Type -AssemblyName UIAutomationClient
        try {
            [System.Windows.Automation.AutomationElement]::FromHandle([ControlTest]::GetDlgItem($dialog,115)).SetFocus()
        } catch [System.Windows.Automation.ElementNotEnabledException], [System.Windows.Automation.ElementNotAvailableException], [InvalidOperationException] {
            Write-Verbose $_
        }
    }
    Wait-ControlState { [ControlTest]::GetForegroundWindow() -eq $dialog } 'Нет фокуса в панели.'
    Start-Sleep -Milliseconds 150
    [void][ControlTest]::PostMessageW($dialog,0x28,[ControlTest]::GetDlgItem($dialog,115),1)
    Wait-ControlState { Test-ShortcutField } 'Нет фокуса в поле записи.'
    Start-Sleep -Milliseconds 120
    foreach ($i in 1..2) {
        if (!(Test-ShortcutField)) { throw 'Запись потеряла фокус.' }
        foreach ($key in 16,17,18,91,92) {
            if ([ControlTest]::GetAsyncKeyState($key) -lt 0) { throw 'Зажат модификатор.' }
        }
        [ControlTest]::keybd_event(0xa0,0x2a,0,0)
        [ControlTest]::keybd_event(0xa0,0x2a,2,0)
        Start-Sleep -Milliseconds 70
    }
    Wait-ControlState { (Get-Label 115) -eq 'Дважды Shift' } 'Двойное нажатие не распознано.'
    Invoke-TestButton 113
    Invoke-TestButton 117
    Wait-ControlState { (Get-Label 102) -eq 'Дважды Shift' } 'Настройка не применена.'
    if (![ControlTest]::RegisterHotKey(0,701,0x4000,0x13)) { throw 'Pause/Break не освобождена.' }
    try {
        Invoke-TestButton 112
        Invoke-TestButton 117
        Wait-ControlState { (Get-Label 116) -like '*занято*' } 'Не выявлен конфликт с занятой клавишей.'
        if ((Get-Label 102) -ne 'Дважды Shift') { throw 'Конфликт изменил настройку.' }
    } finally { [void][ControlTest]::UnregisterHotKey(0,701) }
    $saved = Get-Content -LiteralPath $config
    if ($saved -notcontains 'shortcut=DoubleShift' -or $saved -notcontains 'sound=true') {
        throw 'Не сохранены сочетание или звук.'
    }
    Write-Output 'Double Shift, sound and hotkey conflict OK'
}

$exe = Get-Item (Join-Path $PSScriptRoot '..\dist\BreakSwitcher.exe')
if (Get-Process -Name BreakSwitcher -ErrorAction SilentlyContinue) {throw 'Для проверки нужна свободная горячая клавиша.'}
if (Test-Path (Join-Path $exe.Directory 'updates.enabled')) {throw 'Нужна переносная копия.'}
$title = "BreakSwitcher $($exe.VersionInfo.FileVersion)"
$config = Join-Path $exe.Directory 'BreakSwitcher.ini'
if (Test-Path -LiteralPath $config) {throw 'Для проверки нужна переносная копия без сохранённых настроек.'}
if ($TestRecording) {
    $folder = New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot "..\target\controls-$([guid]::NewGuid())")
    $exe = Copy-Item -LiteralPath $exe.FullName -Destination $folder.FullName -PassThru
    $config = Join-Path $folder.FullName 'BreakSwitcher.ini'
}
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
    if ($TestRecording) { Test-RecordedShortcut }
    Invoke-TestButton 104
    if (!$proc.WaitForExit(4000) -or $proc.ExitCode -ne 0) {throw 'Ошибка выхода через кнопку.'}
    if ($TestRecording) {
        $proc = Start-Process -FilePath $exe.FullName -PassThru -WindowStyle Hidden
        Wait-ControlState { Test-Owner ([ControlTest]::FindWindow('#32770',$title)) } 'Не выполнен повторный запуск.'
        $dialog = [ControlTest]::FindWindow('#32770',$title)
        Wait-ControlState { (Get-Label 102) -eq 'Дважды Shift' } 'Не восстановлено сочетание.'
        Invoke-TestButton 113
        Invoke-TestButton 117
        Wait-ControlState { (Get-Content -LiteralPath $config) -contains 'sound=false' } 'Не удалось отключить звук.'
        Invoke-TestButton 104
        if (!$proc.WaitForExit(4000) -or $proc.ExitCode -ne 0) {throw 'Ошибка выхода после повторного запуска.'}
        Write-Output 'Restart and sound off OK'
    }
    Write-Output "$title · exit OK"
} finally {
    if (!$proc.HasExited) {
        $window = [ControlTest]::FindWindow('BreakSwitcher.Tray',$exe.FullName)
        if (Test-Owner $window) {
            [void][ControlTest]::PostMessageW($window,0x10,0,0)
            [void]$proc.WaitForExit(3000)
        }
    }
    if ($TestRecording -and $proc.HasExited) {
        if (Test-Path -LiteralPath $config) { Remove-Item -LiteralPath $config }
        Remove-Item -LiteralPath $exe.FullName
        [IO.Directory]::Delete($folder.FullName)
    }
}
