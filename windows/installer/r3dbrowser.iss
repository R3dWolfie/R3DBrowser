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

[Run]
Filename: "{app}\R3DBrowser.exe"; Description: "{cm:LaunchProgram,R3DBrowser}"; Flags: nowait postinstall skipifsilent
