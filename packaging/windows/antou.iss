#ifndef BuildDir
  #error Supply /DBuildDir=... with the compiled applications
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif
#define ReleaseVersion "0.2.1"

[Setup]
AppId={{CA51651F-8D1B-487D-AB27-79BFBA295681}
AppName={cm:ProductName}
AppVersion={#ReleaseVersion}
AppPublisher={cm:ProductName}
DefaultDirName={localappdata}\Programs\Antou
DefaultGroupName={cm:ProductName}
DisableProgramGroupPage=yes
UsePreviousGroup=no
UsePreviousLanguage=no
LanguageDetectionMethod=uilanguage
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
UninstallDisplayIcon={app}\antou.exe
UninstallDisplayName={cm:ProductName}
SetupIconFile=..\..\crates\app\ui\antou.ico
OutputDir={#OutputDir}
OutputBaseFilename=Crafting-Table-Setup-{#ReleaseVersion}-windows-x64
VersionInfoVersion={#ReleaseVersion}
VersionInfoProductName=工作台 (Crafting Table)
VersionInfoDescription=工作台 (Crafting Table) Setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes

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
Source: "{#BuildDir}\antou.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BuildDir}\antou-center.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BuildDir}\antou-worker.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "Start-LocalCenter.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\backup_center.py"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\docs\network-setup.md"; DestDir: "{app}"; DestName: "NETWORK-SETUP.md"; Flags: ignoreversion

[Icons]
Name: "{group}\{cm:ProductName}"; Filename: "{app}\antou.exe"; WorkingDir: "{app}"; Check: CanWriteMenuShortcut
Name: "{group}\{cm:StartLocalCenter}"; Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "{code:LocalCenterArguments}"; WorkingDir: "{app}"; Check: CanWriteLocalCenterShortcut
Name: "{userdesktop}\{cm:ProductName}"; Filename: "{app}\antou.exe"; WorkingDir: "{app}"; Tasks: desktopicon; Check: CanWriteDesktopShortcut

[Run]
Filename: "{app}\antou.exe"; Description: "{cm:LaunchProduct}"; Flags: nowait postinstall skipifsilent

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

function LocalCenterArguments(Param: String): String;
begin
  Result := '-NoProfile -ExecutionPolicy Bypass -File "' +
    ExpandConstant('{app}\Start-LocalCenter.ps1') + '"';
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
  Result := MatchesInstallerLink(LinkPath, ExpandConstant('{app}\antou.exe'), '', ExpandConstant('{app}'));
end;

function MatchesCenterLink(const LinkPath: String): Boolean;
begin
  Result := MatchesInstallerLink(
    LinkPath, LocalCenterExecutable, LocalCenterArguments(''), ExpandConstant('{app}'));
end;

function CanWriteMenuShortcut: Boolean;
var
  LinkPath: String;
begin
  LinkPath := ExpandConstant('{group}\{cm:ProductName}.lnk');
  Result := (not FileExists(LinkPath)) or MatchesApplicationLink(LinkPath);
end;

function CanWriteLocalCenterShortcut: Boolean;
var
  LinkPath: String;
begin
  LinkPath := ExpandConstant('{group}\{cm:StartLocalCenter}.lnk');
  Result := (not FileExists(LinkPath)) or MatchesCenterLink(LinkPath);
end;

function CanWriteDesktopShortcut: Boolean;
var
  LinkPath: String;
begin
  LinkPath := ExpandConstant('{userdesktop}\{cm:ProductName}.lnk');
  Result := (not FileExists(LinkPath)) or MatchesApplicationLink(LinkPath);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  PreviousInstallPath := '';
  if not RegQueryStringValue(HKCU64, PreviousUninstallKey, 'Inno Setup: App Path', PreviousInstallPath) then
    RegQueryStringValue(HKCU32, PreviousUninstallKey, 'Inno Setup: App Path', PreviousInstallPath);
  Result := '';
end;

procedure RemovePreviousShortcuts(const Name, CenterName: String);
var
  OldGroup, OldApp, OldCenter, OldDesktop: String;
  Removed: Boolean;
begin
  if Name = CustomMessage('ProductName') then
    Exit;
  OldGroup := ExpandConstant('{userprograms}\') + Name;
  OldApp := OldGroup + '\' + Name + '.lnk';
  OldCenter := OldGroup + '\' + CenterName + '.lnk';
  OldDesktop := ExpandConstant('{userdesktop}\') + Name + '.lnk';
  Removed := False;
  if MatchesApplicationLink(ExpandConstant('{group}\{cm:ProductName}.lnk')) and MatchesApplicationLink(OldApp) then
    Removed := DeleteFile(OldApp);
  if MatchesCenterLink(ExpandConstant('{group}\{cm:StartLocalCenter}.lnk')) and MatchesCenterLink(OldCenter) then
    if DeleteFile(OldCenter) then
      Removed := True;
  if Removed then
    RemoveDir(OldGroup);
  if (not WizardIsTaskSelected('desktopicon') or
      MatchesApplicationLink(ExpandConstant('{userdesktop}\{cm:ProductName}.lnk'))) and
      MatchesApplicationLink(OldDesktop) then
    DeleteFile(OldDesktop);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep <> ssPostInstall) or (PreviousInstallPath = '') or
      (CompareText(RemoveBackslashUnlessRoot(PreviousInstallPath), RemoveBackslashUnlessRoot(ExpandConstant('{app}'))) <> 0) then
    Exit;
  // Remove only the original paths once the upgrade has created a replacement.
  RemovePreviousShortcuts(LegacyProduct, ChineseCenterShortcut);
  RemovePreviousShortcuts(ChineseProduct, ChineseCenterShortcut);
  RemovePreviousShortcuts(EnglishProduct, EnglishCenterShortcut);
end;
