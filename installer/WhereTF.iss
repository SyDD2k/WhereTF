#define MyAppName "WhereTF"
#define MyAppVersion "0.1.0"
#define MyAppExeName "wtf.exe"

[Setup]
AppId={{8F3B5C1E-9C4D-4F2A-8A1E-7C6B9D2E4A10}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher=WhereTF
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
AllowNoIcons=yes
OutputDir=..\dist
OutputBaseFilename=WhereTF-Setup
SetupIconFile=..\assets\logo.ico
WizardStyle=modern
WizardImageFile=..\assets\wizard_banner.bmp
InfoBeforeFile=README_QUICKSTART.txt
Compression=lzma2
SolidCompression=yes
PrivilegesRequired=admin
UninstallDisplayIcon={app}\{#MyAppExeName}

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "startup"; Description: "Launch WhereTF automatically at Windows startup"; GroupDescription: "Startup:"

[Dirs]
Name: "{app}"; Permissions: users-modify

[Files]
Source: "..\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{group}\{cm:UninstallProgram,{#MyAppName}}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "WhereTF"; ValueData: """{app}\{#MyAppExeName}"""; Flags: uninsdeletevalue; Tasks: startup

[Run]
Filename: "netsh.exe"; Parameters: "advfirewall firewall delete rule name=""WhereTF Local Share"""; Flags: runhidden waituntilterminated
Filename: "netsh.exe"; Parameters: "advfirewall firewall add rule name=""WhereTF Local Share"" dir=in action=allow program=""{app}\{#MyAppExeName}"" enable=yes profile=any"; Flags: runhidden waituntilterminated
Filename: "{app}\{#MyAppExeName}"; Description: "Launch WhereTF now"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "taskkill.exe"; Parameters: "/F /IM {#MyAppExeName}"; Flags: runhidden waituntilterminated; RunOnceId: "KillWhereTF"
Filename: "netsh.exe"; Parameters: "advfirewall firewall delete rule name=""WhereTF Local Share"""; Flags: runhidden waituntilterminated; RunOnceId: "DelWhereTFFW"
