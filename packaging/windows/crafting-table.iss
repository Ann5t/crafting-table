#ifndef BuildDir
  #error Supply /DBuildDir=... with the compiled applications
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif
#define ReleaseVersion "0.3.12"

[Setup]
AppId={{CA51651F-8D1B-487D-AB27-79BFBA295681}
AppName={cm:ProductName}
AppVersion={#ReleaseVersion}
AppPublisher={cm:ProductName}
DefaultDirName={localappdata}\Programs\Crafting Table
UsePreviousAppDir=no
DefaultGroupName={cm:ProductName}
DisableProgramGroupPage=yes
UsePreviousGroup=no
UsePreviousLanguage=no
LanguageDetectionMethod=uilanguage
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
UninstallDisplayIcon={app}\crafting-table.exe
UninstallDisplayName={cm:ProductName}
SetupIconFile=..\..\crates\app\ui\crafting-table.ico
OutputDir={#OutputDir}
OutputBaseFilename=Crafting-Table-Setup-{#ReleaseVersion}-windows-x64
VersionInfoVersion={#ReleaseVersion}
VersionInfoProductName=工作台 (Crafting Table)
VersionInfoDescription=工作台 (Crafting Table) Setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
; Official Inno Setup messages, pinned to jrsoftware/issrc 6ef32198ef1f7b7b375cd4b6b90896c2a58eb4c2.
Name: "zh_cn"; MessagesFile: "ChineseSimplified.isl"

[CustomMessages]
en.ProductName=Crafting Table
en.DesktopShortcut=Create a desktop shortcut
en.StartLocalCenter=Start Local Test Center
en.LaunchProduct=Open Crafting Table
zh_cn.ProductName=工作台
zh_cn.DesktopShortcut=创建桌面快捷方式
zh_cn.StartLocalCenter=启动本机测试中心
zh_cn.LaunchProduct=打开工作台

[Tasks]
Name: desktopicon; Description: "{cm:DesktopShortcut}"; Flags: unchecked

[Files]
Source: "{#BuildDir}\crafting-table.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BuildDir}\crafting-table-center.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BuildDir}\crafting-table-worker.exe"; DestDir: "{app}"; Flags: ignoreversion
#if FileExists(AddBackslash(SourcePath) + "browser\node_modules\playwright-core\package.json")
Source: "browser\node_modules\playwright-core\*"; DestDir: "{app}\windows-tools\playwright-core"; Flags: ignoreversion recursesubdirs createallsubdirs
#endif
#if FileExists(AddBackslash(BuildDir) + "windows-tools\node.exe")
Source: "{#BuildDir}\windows-tools\node.exe"; DestDir: "{app}\windows-tools"; Flags: ignoreversion
Source: "{#BuildDir}\windows-tools\Node-LICENSE.txt"; DestDir: "{app}\licenses"; Flags: ignoreversion
#endif
Source: "Start-LocalCenter.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\backup_center.py"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\docs\network-setup.md"; DestDir: "{app}"; DestName: "NETWORK-SETUP.md"; Flags: ignoreversion
Source: "..\..\android\assets\licenses\RaTeX-MIT.txt"; DestDir: "{app}\licenses"; Flags: ignoreversion
Source: "..\..\android\assets\licenses\KaTeX-OFL.txt"; DestDir: "{app}\licenses"; Flags: ignoreversion

[Icons]
Name: "{group}\{cm:ProductName}"; Filename: "{app}\crafting-table.exe"; WorkingDir: "{app}"; AppUserModelID: "dev.craftingtable.desk"; Check: CanWriteMenuShortcut
Name: "{group}\{cm:StartLocalCenter}"; Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "{code:LocalCenterArguments}"; WorkingDir: "{app}"; Check: CanWriteLocalCenterShortcut
Name: "{userdesktop}\{cm:ProductName}"; Filename: "{app}\crafting-table.exe"; WorkingDir: "{app}"; Tasks: desktopicon; Check: CanWriteDesktopShortcut

[Run]
Filename: "{app}\crafting-table.exe"; Description: "{cm:LaunchProduct}"; Flags: nowait postinstall skipifsilent

[Code]
const
  PreviousUninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{CA51651F-8D1B-487D-AB27-79BFBA295681}_is1';
  LegacyProduct = '案头';
  ChineseProduct = '工作台';
  EnglishProduct = 'Crafting Table';
  ChineseCenterShortcut = '启动本机测试中心';
  EnglishCenterShortcut = 'Start Local Test Center';

var
  PreviousInstallPath: String;

function LocalCenterArgumentsAt(const Directory: String): String;
begin
  Result := '-NoProfile -ExecutionPolicy Bypass -File "' +
    AddBackslash(Directory) + 'Start-LocalCenter.ps1"';
end;

function LocalCenterArguments(Param: String): String;
begin
  Result := LocalCenterArgumentsAt(ExpandConstant('{app}'));
end;

function LocalCenterExecutable: String;
begin
  Result := ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe');
end;

function MatchesInstallerLink(const LinkPath, Target, Arguments, WorkingDir: String): Boolean;
var
  Shell, Link: Variant;
  LinkTarget, LinkArguments, LinkDir, LinkIcon, LinkDescription, LinkHotkey: String;
begin
  Result := False;
  if not FileExists(LinkPath) then
    Exit;
  try
    Shell := CreateOleObject('WScript.Shell');
    Link := Shell.CreateShortcut(LinkPath);
    LinkTarget := Link.TargetPath;
    LinkArguments := Link.Arguments;
    LinkDir := Link.WorkingDirectory;
    LinkIcon := Link.IconLocation;
    LinkDescription := Link.Description;
    LinkHotkey := Link.Hotkey;
    Result := (CompareText(LinkTarget, Target) = 0) and (LinkArguments = Arguments) and
      (CompareText(RemoveBackslashUnlessRoot(LinkDir), RemoveBackslashUnlessRoot(WorkingDir)) = 0) and
      (LinkDescription = '') and (LinkHotkey = '') and (Link.WindowStyle = SW_SHOWNORMAL) and
      ((LinkIcon = '') or (LinkIcon = ',0') or (CompareText(LinkIcon, Target + ',0') = 0));
  except
    Log('Preserving unreadable shortcut: ' + LinkPath);
  end;
end;

function MatchesApplicationLink(const LinkPath: String): Boolean;
begin
  Result := MatchesInstallerLink(LinkPath, ExpandConstant('{app}\crafting-table.exe'), '', ExpandConstant('{app}'));
end;

function MatchesCenterLink(const LinkPath: String): Boolean;
begin
  Result := MatchesInstallerLink(
    LinkPath, LocalCenterExecutable, LocalCenterArguments(''), ExpandConstant('{app}'));
end;

function MatchesPreviousApplicationLink(const LinkPath: String): Boolean;
begin
  Result := (PreviousInstallPath <> '') and (
    MatchesInstallerLink(LinkPath, AddBackslash(PreviousInstallPath) + 'antou.exe', '', PreviousInstallPath) or
    MatchesInstallerLink(LinkPath, AddBackslash(PreviousInstallPath) + 'crafting-table.exe', '', PreviousInstallPath));
end;

function MatchesPreviousCenterLink(const LinkPath: String): Boolean;
begin
  Result := (PreviousInstallPath <> '') and MatchesInstallerLink(
    LinkPath, LocalCenterExecutable, LocalCenterArgumentsAt(PreviousInstallPath), PreviousInstallPath);
end;

function CanWriteMenuShortcut: Boolean;
var
  LinkPath: String;
begin
  LinkPath := ExpandConstant('{group}\{cm:ProductName}.lnk');
  Result := (not FileExists(LinkPath)) or MatchesApplicationLink(LinkPath) or MatchesPreviousApplicationLink(LinkPath);
end;

function CanWriteLocalCenterShortcut: Boolean;
var
  LinkPath: String;
begin
  LinkPath := ExpandConstant('{group}\{cm:StartLocalCenter}.lnk');
  Result := (not FileExists(LinkPath)) or MatchesCenterLink(LinkPath) or MatchesPreviousCenterLink(LinkPath);
end;

function CanWriteDesktopShortcut: Boolean;
var
  LinkPath: String;
begin
  LinkPath := ExpandConstant('{userdesktop}\{cm:ProductName}.lnk');
  Result := (not FileExists(LinkPath)) or MatchesApplicationLink(LinkPath) or MatchesPreviousApplicationLink(LinkPath);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  PreviousInstallPath := '';
  if not RegQueryStringValue(HKCU64, PreviousUninstallKey, 'Inno Setup: App Path', PreviousInstallPath) then
    RegQueryStringValue(HKCU32, PreviousUninstallKey, 'Inno Setup: App Path', PreviousInstallPath);
  Result := '';
end;

procedure RegisterExtraCloseApplicationsResources;
var
  LegacyExecutable: String;
begin
  if PreviousInstallPath = '' then
    Exit;
  LegacyExecutable := AddBackslash(PreviousInstallPath) + 'antou.exe';
  if FileExists(LegacyExecutable) then
  begin
#if Ver >= EncodeVer(7, 0, 0)
    RegisterExtraCloseApplicationsResource(LegacyExecutable);
#else
    RegisterExtraCloseApplicationsResource(False, LegacyExecutable);
#endif
  end;
end;

procedure RemovePreviousShortcuts(const Name, CenterName: String);
var
  OldGroup, OldApp, OldCenter, OldDesktop, NewApp, NewCenter, NewDesktop: String;
  Removed: Boolean;
begin
  OldGroup := ExpandConstant('{userprograms}\') + Name;
  OldApp := OldGroup + '\' + Name + '.lnk';
  OldCenter := OldGroup + '\' + CenterName + '.lnk';
  OldDesktop := ExpandConstant('{userdesktop}\') + Name + '.lnk';
  NewApp := ExpandConstant('{group}\{cm:ProductName}.lnk');
  NewCenter := ExpandConstant('{group}\{cm:StartLocalCenter}.lnk');
  NewDesktop := ExpandConstant('{userdesktop}\{cm:ProductName}.lnk');
  Removed := False;
  if (CompareText(OldApp, NewApp) <> 0) and MatchesApplicationLink(NewApp) and MatchesPreviousApplicationLink(OldApp) then
    Removed := DeleteFile(OldApp);
  if (CompareText(OldCenter, NewCenter) <> 0) and MatchesCenterLink(NewCenter) and MatchesPreviousCenterLink(OldCenter) then
    if DeleteFile(OldCenter) then
      Removed := True;
  if Removed then
    RemoveDir(OldGroup);
  if MatchesPreviousApplicationLink(OldDesktop) and (not WizardIsTaskSelected('desktopicon') or
      ((CompareText(OldDesktop, NewDesktop) <> 0) and MatchesApplicationLink(NewDesktop))) then
    DeleteFile(OldDesktop);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep <> ssPostInstall) or (PreviousInstallPath = '') then
    Exit;
  // Remove only the original paths once the upgrade has created a replacement.
  RemovePreviousShortcuts(LegacyProduct, ChineseCenterShortcut);
  RemovePreviousShortcuts(ChineseProduct, ChineseCenterShortcut);
  RemovePreviousShortcuts(EnglishProduct, EnglishCenterShortcut);
end;
