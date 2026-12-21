#requires -Version 7.2
param([ValidateRange(3,120)][int]$FocusTimeout = 15, [switch]$UseInstalled)
# При потере фокуса прекращаем проверку, не нажимая следующую клавишу.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class BreakTest {
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    public static extern IntPtr FindWindow(string cls, string title);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr handle, out uint process);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern IntPtr GetFocus();
    [DllImport("user32.dll")] public static extern IntPtr GetKeyboardLayout(uint id);
    [DllImport("user32.dll", EntryPoint="GetWindowLongPtrW")] public static extern IntPtr GetWindowLongPtr(IntPtr hwnd, int index);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr handle, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern short GetAsyncKeyState(int key);
    [DllImport("user32.dll")] public static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
}
"@
function Wait-Until([scriptblock]$Check, [string]$Failure, [int]$Seconds = 3) {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    while ($watch.ElapsedMilliseconds -lt ($Seconds * 1000)) {
        [Windows.Forms.Application]::DoEvents()
        if (& $Check) {return}
        Start-Sleep -Milliseconds 15
    }
    Write-Output "Foreground test window = $([BreakTest]::GetForegroundWindow() -eq $form.Handle). Field focused = $([BreakTest]::GetFocus() -eq $box.Handle). Interactive = $([Environment]::UserInteractive). Form visible = $($form.Visible). Selection length = $($box.SelectionLength). Layout = $([BreakTest]::GetKeyboardLayout(0).ToInt64() -band 65535)."
    throw $Failure
}
function Test-FieldFocus {
    ([BreakTest]::GetForegroundWindow() -eq $form.Handle) -and ([BreakTest]::GetFocus() -eq $box.Handle)
}
function Send-TestBreak {
    if (!(Test-FieldFocus)) {throw 'Фокус переместился. Ввод отменён.'}
    foreach ($key in 16,17,18,91,92) {
        if ([BreakTest]::GetAsyncKeyState($key) -lt 0) {throw 'Зажат модификатор. Ввод отменён.'}
    }
    if ($shortcut -eq 'Pause/Break') {
        [BreakTest]::keybd_event(0x13,0x45,0,0)
        [BreakTest]::keybd_event(0x13,0x45,2,0)
    } elseif ($shortcut -eq 'Double Shift') {
        foreach ($i in 1..2) {
            if (!(Test-FieldFocus)) { throw 'Фокус переместился. Ввод отменён.' }
            [BreakTest]::keybd_event(0xa0,0x2a,0,0)
            [BreakTest]::keybd_event(0xa0,0x2a,2,0)
            Start-Sleep -Milliseconds 55
        }
    } elseif ($shortcut -eq 'Left Ctrl + Right Shift') {
        [BreakTest]::keybd_event(0xa2,0x1d,0,0)
        [BreakTest]::keybd_event(0xa1,0x36,0,0)
        [BreakTest]::keybd_event(0xa1,0x36,2,0)
        [BreakTest]::keybd_event(0xa2,0x1d,2,0)
    } else {
        try {
            [BreakTest]::keybd_event(0x11,0x1d,0,0)
            [BreakTest]::keybd_event(0x10,0x2a,0,0)
            if (!(Test-FieldFocus)) { throw 'Фокус переместился. Ввод отменён.' }
            [BreakTest]::keybd_event(0x4b,0x25,0,0)
            [BreakTest]::keybd_event(0x4b,0x25,2,0)
            Start-Sleep -Milliseconds 90
        } finally {
            [BreakTest]::keybd_event(0x10,0x2a,2,0)
            [BreakTest]::keybd_event(0x11,0x1d,2,0)
        }
    }
}
function Invoke-BreakCheck([string]$Before, [string]$Expected, [int]$Language) {
    if ($box.Text -cne $Before) {throw 'Поле изменилось. Ввод отменён.'}
    Send-TestBreak
    Wait-Until {
        if (!(Test-FieldFocus)) {throw 'Фокус переместился. Тест остановлен.'}
        ($box.Text -ceq $Expected) -and (([BreakTest]::GetKeyboardLayout(0).ToInt64() -band 65535) -eq $Language)
    } "Не получен ожидаемый результат $Expected с раскладкой $Language."
    $iconId = if ($Language -eq 0x419) {2} else {3}
    Wait-Until { [BreakTest]::GetWindowLongPtr($tray,-21).ToInt64() -eq $iconId } 'Значок в трее не обновился.'
    Write-Output "$shortcut OK   $Before -> $Expected   $Language   tray $iconId"
}
if ($UseInstalled) {
    $exe = (Get-Item (Join-Path $env:LOCALAPPDATA 'Programs\BreakSwitcher\BreakSwitcher.exe')).FullName
    $proc = Get-Process -Name BreakSwitcher
    if ($proc.Count -ne 1 -or $proc.Path -ne $exe) {throw 'Нужна одна запущенная установленная копия.'}
} else {
    $exe = (Get-Item (Join-Path $PSScriptRoot '..\dist\BreakSwitcher.exe')).FullName
    if (Get-Process -Name BreakSwitcher -ErrorAction SilentlyContinue) {throw 'Сначала закройте запущенную копию BreakSwitcher.'}
    if (Test-Path (Join-Path (Split-Path $exe) 'updates.enabled')) {throw 'Нужна переносная копия.'}
}
$config = Join-Path (Split-Path $exe) 'BreakSwitcher.ini'
$shortcut = 'Pause/Break'
if (Test-Path -LiteralPath $config) {
    $setting = Get-Content -LiteralPath $config | Where-Object { $_ -like 'shortcut=*' }
    if ($setting -eq 'shortcut=5:37') { $shortcut = 'Ctrl + Shift + K' }
    elseif ($setting -eq 'shortcut=DoubleShift') { $shortcut = 'Double Shift' }
    elseif ($setting -eq 'shortcut=9:0') { $shortcut = 'Left Ctrl + Right Shift' }
    elseif ($setting -ne 'shortcut=Pause') { throw 'Для проверки выберите Pause/Break, двойной Shift, левый Ctrl + правый Shift или левый Ctrl + левый Shift + K.' }
}
$form = [Windows.Forms.Form]::new()
$form.Text = 'Проверка BreakSwitcher'
$form.StartPosition = 'CenterScreen'
$form.TopMost = $true
$form.ClientSize = [Drawing.Size]::new(360,56)
$box = [Windows.Forms.TextBox]::new()
$box.SetBounds(12,14,336,28)
$form.Controls.Add($box)
if (!$UseInstalled) { $proc = Start-Process -FilePath $exe -PassThru -WindowStyle Hidden }
try {
    Wait-Until { [BreakTest]::FindWindow('BreakSwitcher.Tray',$exe) -ne 0 } 'Нет окна BreakSwitcher.'
    $tray = [BreakTest]::FindWindow('BreakSwitcher.Tray',$exe)
    $ownerId = [uint32]0
    [void][BreakTest]::GetWindowThreadProcessId($tray,[ref]$ownerId)
    if ($ownerId -ne $proc.Id) {throw 'Другой экземпляр держит горячую клавишу.'}
    Wait-Until { [BreakTest]::GetWindowLongPtr($tray,-21).ToInt64() -in 1..3 } 'Программа не активна.'
    $box.Text = 'one Ghbdtn'
    $box.SelectionStart = $box.Text.Length
    $form.Show()
    $form.Activate()
    if ([BreakTest]::GetForegroundWindow() -ne $form.Handle) {
        [void](New-Object -ComObject WScript.Shell).AppActivate($form.Text)
    }
    [void][BreakTest]::SetForegroundWindow($form.Handle)
    [void]$box.Focus()
    if (!(Test-FieldFocus)) {
        Add-Type -AssemblyName UIAutomationClient
        try {
            [System.Windows.Automation.AutomationElement]::FromHandle($box.Handle).SetFocus()
        } catch [System.Windows.Automation.ElementNotEnabledException], [System.Windows.Automation.ElementNotAvailableException], [InvalidOperationException] {
            Write-Verbose $_
        }
    }
    Wait-Until { (Test-FieldFocus) -and [BreakTest]::GetAsyncKeyState(1) -ge 0 } 'Нет фокуса в тестовом поле. Ввод отменён.' $FocusTimeout
    Start-Sleep -Milliseconds 200
    [Windows.Forms.Application]::DoEvents()
    $box.Select($box.Text.Length,0)
    if ($shortcut -eq 'Left Ctrl + Right Shift') {
        if (!(Test-FieldFocus)) { throw 'Нет фокуса в тестовом поле.' }
        foreach ($extra in $false,$true) {
            if (!(Test-FieldFocus)) { throw 'Нет фокуса в тестовом поле.' }
            $shift = if ($extra) {0xa1} else {0xa0}
            $scan = if ($extra) {0x36} else {0x2a}
            [BreakTest]::keybd_event(0xa2,0x1d,0,0)
            [BreakTest]::keybd_event($shift,$scan,0,0)
            try {
                if ($extra -and (Test-FieldFocus)) {
                    [BreakTest]::keybd_event(0x4b,0x25,0,0)
                    [BreakTest]::keybd_event(0x4b,0x25,2,0)
                }
            } finally {
                [BreakTest]::keybd_event($shift,$scan,2,0)
                [BreakTest]::keybd_event(0xa2,0x1d,2,0)
            }
            $watch = [Diagnostics.Stopwatch]::StartNew()
            while ($watch.ElapsedMilliseconds -lt 350) {
                [Windows.Forms.Application]::DoEvents()
                if ($box.Text -cne 'one Ghbdtn') { throw 'Ложное срабатывание сочетания.' }
                Start-Sleep -Milliseconds 15
            }
        }
        Write-Output 'Left Shift and longer chord ignored'
    }
    Invoke-BreakCheck 'one Ghbdtn' 'one Привет' 0x419
    Invoke-BreakCheck 'one Привет' 'one Ghbdtn' 0x409
    $box.Text = 'a ghbdtn? vbh! b'
    $box.Select(2,12)
    Invoke-BreakCheck 'a ghbdtn? vbh! b' 'a привет, мир! b' 0x419
    if ($box.SelectedText -cne 'привет, мир!') {throw 'После замены потеряно выделение.'}
    Invoke-BreakCheck 'a привет, мир! b' 'a ghbdtn? vbh! b' 0x409
    $box.Multiline = $true
    [void]$box.Focus()
    $before = "Ghbdtn?`r`n`tvbh! 💡 " * 12
    $after = "Привет,`r`n`tмир! 💡 " * 12
    $box.Text = "one ${before}two"
    $box.Select(4,$before.Length)
    Invoke-BreakCheck "one ${before}two" "one ${after}two" 0x419
    if ($box.SelectedText -cne $after) {throw 'Границы многострочного выделения изменились.'}
    $box.Undo()
    if ($box.Text -cne "one ${before}two") {throw 'Отмена не восстановила исходный текст.'}
    $box.Multiline = $false
    [void]$box.Focus()
    $box.Clear()
    Invoke-BreakCheck '' '' 0x409
    Invoke-BreakCheck '' '' 0x419
    # Имитируем переключатель показа пароля на одном поле с тестовым словом.
    $box.PasswordChar = '*'
    $box.Text = 'ghbdtn'
    $box.SelectAll()
    Invoke-BreakCheck 'ghbdtn' 'ghbdtn' 0x409
    if ($box.SelectionLength -ne 6) {throw 'Изменилось выделение в защищённом поле.'}
    $box.PasswordChar = [char]0
    $box.SelectAll()
    Invoke-BreakCheck 'ghbdtn' 'привет' 0x419
    $box.ReadOnly = $true
    $box.SelectAll()
    Send-TestBreak
    $watch = [Diagnostics.Stopwatch]::StartNew()
    while ($watch.ElapsedMilliseconds -lt 1300) {
        [Windows.Forms.Application]::DoEvents()
        if (!(Test-FieldFocus)) {throw 'Окно потеряло фокус при проверке поля только для чтения.'}
        if ($box.Text -cne 'привет' -or $box.SelectionLength -ne 6) {
            throw 'Изменился текст или выделение в поле только для чтения.'
        }
        if (([BreakTest]::GetKeyboardLayout(0).ToInt64() -band 65535) -ne 0x419) {
            throw 'Изменился язык в поле только для чтения.'
        }
        Start-Sleep -Milliseconds 15
    }
    Write-Output 'Read-only field preserved'
} finally {
    $form.Dispose()
    if (!$UseInstalled -and !$proc.HasExited) {
        $window = [BreakTest]::FindWindow('BreakSwitcher.Tray',$exe)
        $ownerId = [uint32]0
        [void][BreakTest]::GetWindowThreadProcessId($window,[ref]$ownerId)
        if ($ownerId -eq $proc.Id) {
            [void][BreakTest]::PostMessage($window,0x10,0,0)
            if (!$proc.WaitForExit(3000)) { throw 'Тестовый экземпляр не завершился.' }
        }
    }
}
