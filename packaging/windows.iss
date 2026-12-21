#define Entry "BreakSwitcher.exe"
[Setup]
AppId=BreakSwitcher
AppName=BreakSwitcher
AppVersion={#AppVersion}
AppPublisher=sheinv78
VersionInfoVersion={#AppVersion}.0
DefaultDirName={localappdata}\Programs\BreakSwitcher
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DisableProgramGroupPage=yes
DisableDirPage=yes
DisableWelcomePage=no
UsePreviousTasks=yes
SetupIconFile=..\assets\breakswitcher.ico
UninstallDisplayIcon={app}\{#Entry}
OutputBaseFilename=BreakSwitcher-{#AppVersion}-win-x64-setup
WizardStyle=modern
WizardSizePercent=120,135
WizardImageFile=..\assets\breakswitcher-x64.png
WizardSmallImageFile=..\assets\breakswitcher.png
Compression=lzma2
SolidCompression=yes
CloseApplications=no
RestartApplications=no
SetupMutex=Local\BreakSwitcher.Setup

[Languages]
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"

[Messages]
WelcomeLabel1=Установка BreakSwitcher
WelcomeLabel2=Версия {#AppVersion} для Windows x64. Исправляйте раскладку по Pause/Break, двойному нажатию Shift или своему сочетанию клавиш.
FinishedHeadingLabel=BreakSwitcher установлен
FinishedLabel=Наберите ghbdtn и нажмите Pause/Break. Получится «привет». Чтобы сменить горячую клавишу, щёлкните по значку в трее.

[Tasks]
Name: "autostart"; Description: "Запускать при входе в Windows"; Flags: unchecked
Name: "showtray"; Description: "Показывать значок RU/ENG рядом с часами"; MinVersion: 10.0.22000; Check: IsFirstInstall
Name: "updates"; Description: "Автоматически устанавливать обновления из GitHub Releases"

[Files]
Source: "{#Payload}\{#Entry}"; DestDir: "{app}"; Flags: ignoreversion
Source: "updates.enabled"; DestDir: "{app}"; Tasks: updates

[Icons]
Name: "{userprograms}\BreakSwitcher"; Filename: "{app}\{#Entry}"
Name: "{userstartup}\BreakSwitcher"; Filename: "{app}\{#Entry}"; Tasks: autostart

[InstallDelete]
Type: files; Name: "{userstartup}\BreakSwitcher.lnk"; Tasks: not autostart
Type: files; Name: "{app}\updates.enabled"; Tasks: not updates

[UninstallDelete]
Type: files; Name: "{app}\BreakSwitcher.ini"
Type: files; Name: "{app}\updates.enabled"
Type: files; Name: "{app}\last-check"
Type: files; Name: "{app}\pending-setup.exe"

[Run]
Filename: "{app}\{#Entry}"; Flags: nowait; Check: RunAfterSetup; AfterInstall: ApplyTrayChoice

[Code]
const
  TrayRoot = 'Control Panel\NotifyIconSettings';
var
  WasRunning, ShowTray: Boolean;

function IsFirstInstall: Boolean;
begin
  Result := not FileExists(ExpandConstant('{app}\{#Entry}'));
end;

{ В Windows 11 Проводник создаёт запись после появления значка.
  Учитываем только точный путь к программе и номер её значка.
  Уже заданный выбор пользователя, включая скрытие, имеет приоритет. }
function TryShowTrayIcon: Boolean;
var
  Keys: TArrayOfString;
  I: Integer;
  Key, Path, Expected: String;
  IconId: Cardinal;
begin
  Result := False;
  Expected := ExpandConstant('{app}\{#Entry}');
  if not RegGetSubkeyNames(HKCU, TrayRoot, Keys) then exit;
  for I := 0 to GetArrayLength(Keys) - 1 do begin
    Key := TrayRoot + '\' + Keys[I];
    if RegQueryStringValue(HKCU, Key, 'ExecutablePath', Path) and
       (CompareText(Path, Expected) = 0) and
       RegQueryDWordValue(HKCU, Key, 'UID', IconId) and (IconId = 1) then begin
      if not RegValueExists(HKCU, Key, 'IsPromoted') then
        RegWriteDWordValue(HKCU, Key, 'IsPromoted', 1);
      Result := True;
      exit;
    end;
  end;
end;

procedure ApplyTrayChoice;
var
  Attempt: Integer;
begin
  if not ShowTray then exit;
  for Attempt := 1 to 8 do begin
    Sleep(200);
    if TryShowTrayIcon then exit;
  end;
end;

procedure LayoutCover(Image: TBitmapImage; Heading, Body: TNewStaticText);
var
  Width, Height, Margin: Integer;
begin
  Width := Image.Parent.ClientWidth;
  Height := Width * Image.Bitmap.Height div Image.Bitmap.Width;
  Image.SetBounds(0, 0, Width, Height);
  Margin := ScaleX(20);
  Heading.SetBounds(Margin, Height + ScaleY(16), Width - 2 * Margin, 1);
  Heading.AdjustHeight;
  Body.SetBounds(Margin, Heading.Top + Heading.Height + ScaleY(8), Heading.Width, 1);
  Body.AdjustHeight;
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if CurPageID = wpWelcome then
    LayoutCover(WizardForm.WizardBitmapImage, WizardForm.WelcomeLabel1, WizardForm.WelcomeLabel2)
  else if CurPageID = wpFinished then
    LayoutCover(WizardForm.WizardBitmapImage2, WizardForm.FinishedHeadingLabel, WizardForm.FinishedLabel);
end;

function IsUpdate: Boolean;
begin
  Result := ExpandConstant('{param:AUTOUPDATE|0}') = '1';
end;

function RunAfterSetup: Boolean;
begin
  Result := not WizardSilent or (IsUpdate and WasRunning);
end;

function StopInstalled: Boolean;
var
  Window: HWND;
  Title: String;
  Attempt: Integer;
begin
  Title := ExpandConstant('{app}\{#Entry}');
  Window := FindWindowByWindowName(Title);
  WasRunning := (Window <> 0) and (Window = FindWindowByClassName('BreakSwitcher.Tray'));
  Result := not WasRunning;
  if Result then exit;
  PostMessage(Window, $0010, 0, 0);
  for Attempt := 1 to 100 do begin
    Sleep(50);
    if FindWindowByWindowName(Title) <> Window then begin
      Sleep(200);
      Result := True;
      exit;
    end;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Previous, Incoming: Int64;
  Exists: Boolean;
begin
  Result := '';
  ShowTray := IsFirstInstall and not WizardSilent and WizardIsTaskSelected('showtray');
  Exists := GetPackedVersion(ExpandConstant('{app}\{#Entry}'), Previous);
  if not StrToVersion('{#AppVersion}.0', Incoming) then RaiseException('Неверный номер версии.');
  if IsUpdate and (not Exists or not FileExists(ExpandConstant('{app}\updates.enabled'))) then
    Result := 'Автоматическое обновление отключено.'
  else if Exists and ((Previous > Incoming) or (IsUpdate and (Previous = Incoming))) then
    Result := 'Уже установлена эта или более новая версия.'
  else if not StopInstalled then
    Result := 'Закройте BreakSwitcher через значок в трее и повторите установку.';
end;

function InitializeUninstall: Boolean;
begin
  Result := StopInstalled;
  if not Result and not UninstallSilent then
    MsgBox('Закройте BreakSwitcher через значок в трее и повторите удаление.', mbError, MB_OK);
end;
