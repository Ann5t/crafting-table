; Nexus Windows 安装包（Inno Setup）
#define MyAppName "Nexus"
#define MyAppVersion "1.1.8"
#define MyAppPublisher "Nexus"
#define MyAppExeName "nexusd.exe"

[Setup]
AppId={{8F3A6C21-9B7E-4C55-9E1A-2D6C0B4F7A11}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={autopf}\Nexus
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
OutputDir=..\dist
OutputBaseFilename=nexus-setup-{#MyAppVersion}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
UninstallDisplayIcon={app}\{#MyAppExeName}

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "autostart"; Description: "开机时自动启动 hub"; GroupDescription: "其它:"; Flags: unchecked

[Files]
Source: "..\dist\win-x64\nexusd.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\win-x64\nexus-agentd.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\adapters\*.yaml"; DestDir: "{app}\adapters"; Flags: ignoreversion
Source: "..\DIST.md"; DestDir: "{app}"; DestName: "README.md"; Flags: ignoreversion
Source: "..\app\run-hub.cmd"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Nexus Hub"; Filename: "{app}\run-hub.cmd"; WorkingDir: "{app}"; IconFilename: "{app}\{#MyAppExeName}"
Name: "{group}\卸载 Nexus"; Filename: "{uninstallexe}"
Name: "{commonstartup}\Nexus Hub"; Filename: "{app}\run-hub.cmd"; WorkingDir: "{app}"; Tasks: autostart

[Run]
Filename: "{app}\run-hub.cmd"; Description: "现在启动 hub"; Flags: postinstall nowait shellexec

[UninstallRun]
Filename: "taskkill.exe"; Parameters: "/F /IM nexusd.exe"; Flags: runhidden; RunOnceId: "StopHub"






