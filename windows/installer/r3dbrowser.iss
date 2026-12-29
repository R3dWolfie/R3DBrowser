; Made by windows\package.ps1, which passes Version and Stage.
[Setup]
AppId={{6E0B6C0E-3C1B-4B0B-9C57-52334442524F}
AppName=R3DBrowser
AppVersion={#Version}
AppVerName=R3DBrowser {#Version} (preview)
AppPublisher=R3dWolfie
AppPublisherURL=https://github.com/R3dWolfie/R3DBrowser
AppSupportURL=https://github.com/R3dWolfie/R3DBrowser/issues
DefaultDirName={autopf}\R3DBrowser
DefaultGroupName=R3DBrowser
DisableProgramGroupPage=yes
; For this user only, so it needs no administrator.
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
OutputBaseFilename=R3DBrowser-{#Version}-windows-setup
UninstallDisplayIcon={app}\R3DBrowser.exe
UninstallDisplayName=R3DBrowser
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
InfoBeforeFile=before.txt
CloseApplications=yes
ChangesAssociations=yes

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"; InfoBeforeFile: "before-es.txt"

[Tasks]
Name: "desktop"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

; Libraries an older version had and this one does not would be loaded by mistake.
[InstallDelete]
Type: filesandordirs; Name: "{app}\webkit"
Type: files; Name: "{app}\*.dll"

[Files]
Source: "{#Stage}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\R3DBrowser"; Filename: "{app}\R3DBrowser.exe"
Name: "{autodesktop}\R3DBrowser"; Filename: "{app}\R3DBrowser.exe"; Tasks: desktop

; What makes Windows offer this program where it asks which one opens links (windows/src/default_browser.rs).
[Registry]
Root: HKCU; Subkey: "Software\Classes\R3DBrowserURL"; ValueType: string; ValueData: "R3DBrowser link"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\R3DBrowserURL"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\R3DBrowserURL\DefaultIcon"; ValueType: string; ValueData: "{app}\R3DBrowser.exe,0"
Root: HKCU; Subkey: "Software\Classes\R3DBrowserURL\shell\open\command"; ValueType: string; ValueData: """{app}\R3DBrowser.exe"" ""%1"""
Root: HKCU; Subkey: "Software\Classes\R3DBrowserHTML"; ValueType: string; ValueData: "R3DBrowser page"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\R3DBrowserHTML\DefaultIcon"; ValueType: string; ValueData: "{app}\R3DBrowser.exe,0"
Root: HKCU; Subkey: "Software\Classes\R3DBrowserHTML\shell\open\command"; ValueType: string; ValueData: """{app}\R3DBrowser.exe"" ""%1"""
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\R3DBrowser"; ValueType: string; ValueData: "R3DBrowser"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\R3DBrowser\DefaultIcon"; ValueType: string; ValueData: "{app}\R3DBrowser.exe,0"
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\R3DBrowser\shell\open\command"; ValueType: string; ValueData: """{app}\R3DBrowser.exe"""
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\R3DBrowser\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "R3DBrowser"
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\R3DBrowser\Capabilities"; ValueType: string; ValueName: "ApplicationIcon"; ValueData: "{app}\R3DBrowser.exe,0"
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\R3DBrowser\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "A fast, light web browser"
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\R3DBrowser\Capabilities\StartMenu"; ValueType: string; ValueName: "StartMenuInternet"; ValueData: "R3DBrowser"
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\R3DBrowser\Capabilities\URLAssociations"; ValueType: string; ValueName: "http"; ValueData: "R3DBrowserURL"
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\R3DBrowser\Capabilities\URLAssociations"; ValueType: string; ValueName: "https"; ValueData: "R3DBrowserURL"
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\R3DBrowser\Capabilities\FileAssociations"; ValueType: string; ValueName: ".htm"; ValueData: "R3DBrowserHTML"
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\R3DBrowser\Capabilities\FileAssociations"; ValueType: string; ValueName: ".html"; ValueData: "R3DBrowserHTML"
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\R3DBrowser\Capabilities\FileAssociations"; ValueType: string; ValueName: ".pdf"; ValueData: "R3DBrowserHTML"
; What heads its notices (windows/src/desktop.rs).
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\R3dWolfie.R3DBrowser"; ValueType: string; ValueName: "DisplayName"; ValueData: "R3DBrowser"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "R3DBrowser"; ValueData: "Software\Clients\StartMenuInternet\R3DBrowser\Capabilities"; Flags: uninsdeletevalue

[Run]
Filename: "{app}\R3DBrowser.exe"; Description: "{cm:LaunchProgram,R3DBrowser}"; Flags: nowait postinstall skipifsilent

; Left behind if the computer went off during an update.
[UninstallDelete]
Type: files; Name: "{app}\updating"

[Code]
// An update: the browser starts this as it ends (windows/src/update.rs), without a window and with
// /UPDATE=1. While it is at work it holds the file "updating" open, so that a browser started
// meanwhile knows to leave again. It asks for the browser to be opened by making /OPENFILE.
const
  RunOnce = 'Software\Microsoft\Windows\CurrentVersion\RunOnce';
  Patience = 60000;

var
  Updating: TFileStream;
  Home: String;

function GetForegroundWindow: HWND;
  external 'GetForegroundWindow@user32.dll stdcall';

// As [Run] says, Setup would hide itself and then open the browser, which takes a few seconds. By
// then another program is in front, and Windows does not let the browser pass it. So it is opened
// here, and Setup stays until its window has come, or the user has gone elsewhere.
function NextButtonClick(CurPageID: Integer): Boolean;
var
  Code, Waited: Integer;
  Front: HWND;
begin
  Result := True;
  if (CurPageID <> wpFinished) or (WizardForm.RunList.Items.Count = 0) or not WizardForm.RunList.Checked[0] then
    Exit;
  Front := GetForegroundWindow;
  if not Exec(ExpandConstant('{app}\R3DBrowser.exe'), '', ExpandConstant('{app}'), SW_SHOWNORMAL, ewNoWait, Code) then
    Exit;
  WizardForm.RunList.Checked[0] := False;
  Waited := 0;
  while (GetForegroundWindow = Front) and (Waited < 15000) do
  begin
    Sleep(50);
    Waited := Waited + 50;
  end;
end;

function IsUpdate: Boolean;
begin
  Result := ExpandConstant('{param:UPDATE|0}') = '1';
end;

function InUse(const Name: String): Boolean;
var
  Stream: TFileStream;
begin
  Result := False;
  if FileExists(Name) then
    try
      Stream := TFileStream.Create(Name, fmOpenReadWrite or fmShareExclusive);
      Stream.Free;
    except
      Result := True;
    end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Waited: Integer;
begin
  Result := '';
  if not IsUpdate then
    Exit;
  Home := ExpandConstant('{app}');
  Updating := TFileStream.Create(Home + '\updating', fmCreate);
  // The browser is still closing, and WebKit's processes end a little after it.
  Waited := 0;
  while InUse(Home + '\R3DBrowser.exe') or InUse(Home + '\webkit\WebKit2.dll') do
  begin
    if Waited >= Patience then
    begin
      Result := 'R3DBrowser is still running.';
      Exit;
    end;
    Sleep(200);
    Waited := Waited + 200;
  end;
  // From here on the program is not whole until the end. Should the computer go off, Windows
  // starts this again at the next login. (No /DIR: Windows takes 260 characters at most, and
  // Setup knows the folder from the last time.)
  RegWriteStringValue(HKEY_CURRENT_USER, RunOnce, 'R3DBrowserUpdate',
    '"' + ExpandConstant('{srcexe}') + '" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /CURRENTUSER /UPDATE=1');
end;

procedure DeinitializeSetup;
var
  OpenFile: String;
  Code: Integer;
begin
  if Updating = nil then
    Exit;
  RegDeleteValue(HKEY_CURRENT_USER, RunOnce, 'R3DBrowserUpdate');
  Updating.Free;
  DeleteFile(Home + '\updating');
  OpenFile := ExpandConstant('{param:OPENFILE|}');
  if (OpenFile <> '') and FileExists(OpenFile) then
  begin
    DeleteFile(OpenFile);
    Exec(Home + '\R3DBrowser.exe', '', Home, SW_SHOW, ewNoWait, Code);
  end;
end;

function DeleteAppContainerProfile(Name: String): Integer;
  external 'DeleteAppContainerProfile@userenv.dll stdcall delayload uninstallonly';

// The container that pages run in (windows/src/webkit/sandbox.rs), with its folder.
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    try
      DeleteAppContainerProfile('R3DBrowser.Page');
    except
      // It is empty, and in no one's way.
    end;
end;
