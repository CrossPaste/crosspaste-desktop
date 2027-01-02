; CrossPaste Windows Desktop Installer (Inno Setup 6)
;
; Invoked by apps/windows/scripts/build.ps1 via ISCC.exe:
;   ISCC.exe /DMyAppVersion=3.0.0 /DMyAppFullVersion=3.0.0.1 /DMyArch=x64 \
;            /DMySourceDir=... /DMyOutputDir=... /DMyOutputBaseFilename=... \
;            /DMyRepoRoot=... apps\windows\packaging\CrossPaste.iss

#ifndef MyAppName
  #define MyAppName "CrossPaste"
#endif
#ifndef MyAppVersion
  #define MyAppVersion "3.0.1"
#endif
#ifndef MyAppFullVersion
  #define MyAppFullVersion "3.0.1.0"
#endif
#ifndef MyAppPublisher
  #define MyAppPublisher "Shenzhen Compile Future Technology Co., Ltd"
#endif
#ifndef MyAppURL
  #define MyAppURL "https://crosspaste.com"
#endif
#ifndef MyAppExeName
  #define MyAppExeName "CrossPaste.exe"
#endif
#ifndef MyArch
  #define MyArch "x64"
#endif
#ifndef MySourceDir
  #define MySourceDir "..\dist\nativeaot-win-x64"
#endif
#ifndef MyOutputDir
  #define MyOutputDir "..\dist"
#endif
#ifndef MyOutputBaseFilename
  #define MyOutputBaseFilename "CrossPaste-" + MyAppVersion + "-windows-" + MyArch + "-setup"
#endif
#ifndef MyRepoRoot
  #define MyRepoRoot "..\..\.."
#endif

[Setup]
; Stable GUID so upgrades replace the existing installation in-place rather than installing side-by-side.
AppId={{7E4B6A18-2D9C-4A8F-B1E7-5F9D2C8A3E14}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}
AppUpdatesURL={#MyAppURL}
VersionInfoVersion={#MyAppFullVersion}
VersionInfoCompany={#MyAppPublisher}
VersionInfoDescription={#MyAppName} Installer
VersionInfoProductName={#MyAppName}
VersionInfoProductVersion={#MyAppFullVersion}
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
; Default to per-user install so updates via NetSparkle work without unnecessary UAC prompts,
; while allowing elevation to all-users via /ALLUSERS or interactive override.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
MinVersion=10.0.17763
#if MyArch == "arm64"
ArchitecturesAllowed=arm64
ArchitecturesInstallIn64BitMode=arm64
#else
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
#endif
LicenseFile={#MyRepoRoot}\LICENSE
#ifdef MyBundledCrossMouse
InfoBeforeFile={#MySourceDir}\LICENSE-CrossMouse.txt
#endif
SetupIconFile={#MyRepoRoot}\assets\icons\app\crosspaste.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
UninstallDisplayName={#MyAppName}
OutputDir={#MyOutputDir}
OutputBaseFilename={#MyOutputBaseFilename}
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
; Ensure running CrossPaste and CLI processes are closed cleanly during in-place upgrades.
; Relaunch is handled either by [Run] (interactive) or by NetSparkle's post-install launcher.
CloseApplications=force
CloseApplicationsFilter=*.exe,*.dll
RestartApplications=no
ChangesEnvironment=yes
#ifdef MySignTool
SignTool=crosspaste
SignedUninstaller=yes
SignToolRetryCount=0
#endif

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
; Bundled from jrsoftware/issrc (is-6_7_1 Unofficial) because Inno Setup 6 does not ship them by default.
Name: "chinesesimplified"; MessagesFile: "Languages\ChineseSimplified.isl"
Name: "chinesetraditional"; MessagesFile: "Languages\ChineseTraditional.isl"
Name: "farsi"; MessagesFile: "Languages\Farsi.isl"
#if FileExists(CompilerPath + "Languages\Japanese.isl")
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"
#endif
#if FileExists(CompilerPath + "Languages\Korean.isl")
Name: "korean"; MessagesFile: "compiler:Languages\Korean.isl"
#endif
#if FileExists(CompilerPath + "Languages\German.isl")
Name: "german"; MessagesFile: "compiler:Languages\German.isl"
#endif
#if FileExists(CompilerPath + "Languages\French.isl")
Name: "french"; MessagesFile: "compiler:Languages\French.isl"
#endif
#if FileExists(CompilerPath + "Languages\Spanish.isl")
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
#endif
#if FileExists(CompilerPath + "Languages\Portuguese.isl")
Name: "portuguese"; MessagesFile: "compiler:Languages\Portuguese.isl"
#endif
#if FileExists(CompilerPath + "Languages\BrazilianPortuguese.isl")
Name: "brazilianportuguese"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"
#endif
#if FileExists(CompilerPath + "Languages\Russian.isl")
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"
#endif

[CustomMessages]
english.AutoStartTask=Launch CrossPaste automatically when Windows starts
english.AddCliToPathTask=Add CrossPaste CLI (crosspaste-cli) to user PATH
chinesesimplified.AutoStartTask=开机时自动启动 CrossPaste
chinesesimplified.AddCliToPathTask=将 CrossPaste CLI (crosspaste-cli) 添加到用户 PATH
chinesetraditional.AutoStartTask=登入 Windows 時自動啟動 CrossPaste
chinesetraditional.AddCliToPathTask=將 CrossPaste CLI (crosspaste-cli) 加入使用者 PATH
farsi.AutoStartTask=اجرای خودکار CrossPaste هنگام راه‌اندازی Windows
farsi.AddCliToPathTask=افزودن CrossPaste CLI (crosspaste-cli) به PATH کاربری
#if FileExists(CompilerPath + "Languages\Japanese.isl")
japanese.AutoStartTask=Windows 起動時に CrossPaste を自動起動する
japanese.AddCliToPathTask=CrossPaste CLI (crosspaste-cli) をユーザーの PATH に追加する
#endif
#if FileExists(CompilerPath + "Languages\Korean.isl")
korean.AutoStartTask=Windows 시작 시 CrossPaste 자동 실행
korean.AddCliToPathTask=CrossPaste CLI (crosspaste-cli)를 사용자 PATH에 추가
#endif
#if FileExists(CompilerPath + "Languages\German.isl")
german.AutoStartTask=CrossPaste beim Windows-Start automatisch ausführen
german.AddCliToPathTask=CrossPaste CLI (crosspaste-cli) zur Benutzer-PATH-Variable hinzufügen
#endif
#if FileExists(CompilerPath + "Languages\French.isl")
french.AutoStartTask=Lancer CrossPaste automatiquement au démarrage de Windows
french.AddCliToPathTask=Ajouter CrossPaste CLI (crosspaste-cli) au PATH utilisateur
#endif
#if FileExists(CompilerPath + "Languages\Spanish.isl")
spanish.AutoStartTask=Iniciar CrossPaste automáticamente al arrancar Windows
spanish.AddCliToPathTask=Añadir CrossPaste CLI (crosspaste-cli) al PATH de usuario
#endif
#if FileExists(CompilerPath + "Languages\Portuguese.isl")
portuguese.AutoStartTask=Iniciar o CrossPaste automaticamente com o Windows
portuguese.AddCliToPathTask=Adicionar o CrossPaste CLI (crosspaste-cli) ao PATH do utilizador
#endif
#if FileExists(CompilerPath + "Languages\BrazilianPortuguese.isl")
brazilianportuguese.AutoStartTask=Iniciar o CrossPaste automaticamente com o Windows
brazilianportuguese.AddCliToPathTask=Adicionar o CrossPaste CLI (crosspaste-cli) ao PATH do usuário
#endif
#if FileExists(CompilerPath + "Languages\Russian.isl")
russian.AutoStartTask=Запускать CrossPaste автоматически при входе в Windows
russian.AddCliToPathTask=Добавить CrossPaste CLI (crosspaste-cli) в пользовательскую переменную PATH
#endif

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
; Per-user registry tasks are restricted to non-admin installs so elevated all-users installs
; never write HKCU autostart/PATH entries into the administrator account's profile.
Name: "autostart"; Description: "{cm:AutoStartTask}"; GroupDescription: "{cm:AdditionalIcons}"; Check: not IsAdminInstallMode
Name: "addtopath"; Description: "{cm:AddCliToPathTask}"; GroupDescription: "{cm:AdditionalIcons}"; Check: not IsAdminInstallMode

[InstallDelete]
; Clean read-only app-bundled CrossMouse binaries and license notice before overwrite upgrades so
; removed DLLs or pure-AGPL switches never leave stale files behind. User data lives outside {app}.
Type: filesandordirs; Name: "{app}\plugins\com.crosspaste.mouse"
Type: files; Name: "{app}\LICENSE-CrossMouse.txt"
; Remove legacy Windows App SDK 1.8 ML/AI/Widgets/DWrite and framework-deployment files left behind
; when upgrading in-place from builds that referenced the monolithic Microsoft.WindowsAppSDK package.
Type: files; Name: "{app}\onnxruntime.dll"
Type: files; Name: "{app}\onnxruntime_providers_shared.dll"
Type: files; Name: "{app}\DirectML.dll"
Type: files; Name: "{app}\DWriteCore.dll"
Type: files; Name: "{app}\Microsoft.Windows.Widgets.dll"
Type: files; Name: "{app}\Microsoft.Windows.Widgets.winmd"
Type: files; Name: "{app}\Microsoft.Windows.AI.MachineLearning.dll"
Type: files; Name: "{app}\Microsoft.Windows.AI.MachineLearning.winmd"
Type: files; Name: "{app}\Microsoft.Windows.AI.AICapabilities.dll"
Type: files; Name: "{app}\Microsoft.Windows.AI.ContentSafety.dll"
Type: files; Name: "{app}\Microsoft.Windows.AI.ContentSafety.winmd"
Type: files; Name: "{app}\Microsoft.Windows.AI.Imaging.dll"
Type: files; Name: "{app}\Microsoft.Windows.AI.Imaging.winmd"
Type: files; Name: "{app}\Microsoft.Windows.AI.Text.dll"
Type: files; Name: "{app}\Microsoft.Windows.AI.Text.winmd"
Type: files; Name: "{app}\Microsoft.Windows.AI.winmd"
Type: files; Name: "{app}\Microsoft.Windows.AI.ContentModerationInternal.winmd"
Type: files; Name: "{app}\Microsoft.Windows.AI.Foundation.winmd"
Type: files; Name: "{app}\Microsoft.Windows.AI.FoundationInternal.winmd"
Type: files; Name: "{app}\Microsoft.Windows.AI.GenerativeInternal.winmd"
Type: files; Name: "{app}\Microsoft.Windows.Internal.AI.Generative.winmd"
Type: files; Name: "{app}\Microsoft.Windows.Internal.Vision.winmd"
Type: files; Name: "{app}\Microsoft.Windows.PrivateCommon.winmd"
Type: files; Name: "{app}\Microsoft.Windows.SemanticSearch.winmd"
Type: files; Name: "{app}\Microsoft.Windows.Vision.winmd"
Type: files; Name: "{app}\Microsoft.Windows.VisionInternal.winmd"
Type: files; Name: "{app}\Microsoft.Windows.Workloads.dll"
Type: files; Name: "{app}\Microsoft.Windows.Workloads.Resources.dll"
Type: files; Name: "{app}\Microsoft.Windows.Workloads.Resources_ec.dll"
Type: files; Name: "{app}\Microsoft.Windows.Workloads.winmd"
Type: files; Name: "{app}\Microsoft.Windows.Private.Workloads.SessionManager.winmd"
Type: files; Name: "{app}\Microsoft.Graphics.Imaging.dll"
Type: files; Name: "{app}\Microsoft.Graphics.Imaging.winmd"
Type: files; Name: "{app}\Microsoft.Graphics.ImagingInternal.winmd"
Type: files; Name: "{app}\Microsoft.Graphics.ImagingInternal.ImageObjectRemover.winmd"
Type: files; Name: "{app}\Microsoft.Graphics.Internal.Imaging.winmd"
Type: files; Name: "{app}\SessionHandleIPCProxyStub.dll"
Type: files; Name: "{app}\NpuDetect\NPUDetect.dll"
Type: dirifempty; Name: "{app}\NpuDetect"
Type: files; Name: "{app}\workloads.json"
Type: files; Name: "{app}\workloads.365.json"
Type: files; Name: "{app}\workloads.j32.json"
Type: files; Name: "{app}\workloads.lnl.json"
Type: files; Name: "{app}\workloads.qnn.json"
Type: files; Name: "{app}\workloads.stx.json"
Type: files; Name: "{app}\WindowsAppRuntime.png"
Type: files; Name: "{app}\WindowsAppSdk.AppxDeploymentExtensions.Desktop.dll"
Type: files; Name: "{app}\WindowsAppSdk.AppxDeploymentExtensions.Desktop-EventLog-Instrumentation.dll"
Type: files; Name: "{app}\WindowsAppRuntime.DeploymentExtensions.OneCore.dll"
Type: files; Name: "{app}\Microsoft.WindowsAppRuntime.Insights.Resource.dll"

[Files]
Source: "{#MySourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "*.pdb"

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\Assets\Icons\crosspaste.ico"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\Assets\Icons\crosspaste.ico"; Tasks: desktopicon

[Registry]
; Register crosspaste:// URL scheme matching Kotlin desktop packaging.
Root: HKA; Subkey: "Software\Classes\crosspaste"; ValueType: string; ValueData: "URL:CrossPaste Protocol"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\crosspaste"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\crosspaste\DefaultIcon"; ValueType: string; ValueData: """{app}\{#MyAppExeName}"",0"
Root: HKA; Subkey: "Software\Classes\crosspaste\shell\open\command"; ValueType: string; ValueData: """{app}\{#MyAppExeName}"" ""%1"""

; Auto-start entry matching Rust WindowsAppStartUpService format (`"<exe>" --minimize`).
; Restricted to per-user installs; unconditional per-user uninstall cleanup also runs in CurUninstallStepChanged.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "CrossPaste"; ValueData: """{app}\{#MyAppExeName}"" --minimize"; Tasks: autostart; Check: not IsAdminInstallMode; Flags: uninsdeletevalue

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

[Code]
const
  UserEnvironmentKey = 'Environment';
  MaxCombinedPathChars = 8191;

function NormalizePathEntry(const Value: string): string;
var
  Trimmed: string;
begin
  Trimmed := Trim(Value);
  if (Length(Trimmed) >= 2) and (Trimmed[1] = '"') and (Trimmed[Length(Trimmed)] = '"') then
    Trimmed := Trim(Copy(Trimmed, 2, Length(Trimmed) - 2));
  while (Length(Trimmed) > 3) and ((Trimmed[Length(Trimmed)] = '\') or (Trimmed[Length(Trimmed)] = '/')) do
    Delete(Trimmed, Length(Trimmed), 1);
  Result := Lowercase(Trimmed);
end;

function PathContainsEntry(const PathValue, TargetDir: string): Boolean;
var
  Remaining, Entry, TargetNorm: string;
  SepPos: Integer;
begin
  Result := False;
  TargetNorm := NormalizePathEntry(TargetDir);
  if TargetNorm = '' then
    Exit;

  Remaining := PathValue;
  while Remaining <> '' do
  begin
    SepPos := Pos(';', Remaining);
    if SepPos > 0 then
    begin
      Entry := Copy(Remaining, 1, SepPos - 1);
      Delete(Remaining, 1, SepPos);
    end
    else
    begin
      Entry := Remaining;
      Remaining := '';
    end;

    if NormalizePathEntry(Entry) = TargetNorm then
    begin
      Result := True;
      Exit;
    end;
  end;
end;

function RemovePathEntry(const PathValue, TargetDir: string; var Changed: Boolean): string;
var
  Remaining, Entry, TargetNorm, Output: string;
  SepPos: Integer;
begin
  Changed := False;
  Output := '';
  TargetNorm := NormalizePathEntry(TargetDir);
  Remaining := PathValue;
  while Remaining <> '' do
  begin
    SepPos := Pos(';', Remaining);
    if SepPos > 0 then
    begin
      Entry := Copy(Remaining, 1, SepPos - 1);
      Delete(Remaining, 1, SepPos);
    end
    else
    begin
      Entry := Remaining;
      Remaining := '';
    end;

    if (Trim(Entry) <> '') and (NormalizePathEntry(Entry) = TargetNorm) then
    begin
      Changed := True;
    end
    else if Trim(Entry) <> '' then
    begin
      if Output <> '' then
        Output := Output + ';';
      Output := Output + Entry;
    end;
  end;
  Result := Output;
end;

procedure AddCliDirToUserPath(const CliDir: string);
var
  UserPath, MachinePath, UpdatedPath: string;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, UserEnvironmentKey, 'Path', UserPath) then
    UserPath := '';
  if PathContainsEntry(UserPath, CliDir) then
    Exit;

  if not RegQueryStringValue(HKEY_LOCAL_MACHINE, 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment', 'Path', MachinePath) then
    MachinePath := '';

  if Trim(UserPath) = '' then
    UpdatedPath := CliDir
  else if UserPath[Length(UserPath)] = ';' then
    UpdatedPath := UserPath + CliDir
  else
    UpdatedPath := UserPath + ';' + CliDir;

  // Match WindowsUserPathManager / Rust cli_tool.rs guard against cmd.exe 8191-char limit.
  if (Length(MachinePath) + 1 + Length(UpdatedPath)) > MaxCombinedPathChars then
    Exit;

  RegWriteExpandStringValue(HKEY_CURRENT_USER, UserEnvironmentKey, 'Path', UpdatedPath);
end;

procedure RemoveCliDirFromUserPath(const CliDir: string);
var
  UserPath, UpdatedPath: string;
  Changed: Boolean;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, UserEnvironmentKey, 'Path', UserPath) then
    Exit;

  UpdatedPath := RemovePathEntry(UserPath, CliDir, Changed);
  if Changed then
    RegWriteExpandStringValue(HKEY_CURRENT_USER, UserEnvironmentKey, 'Path', UpdatedPath);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and (not IsAdminInstallMode) and WizardIsTaskSelected('addtopath') then
  begin
    AddCliDirToUserPath(ExpandConstant('{app}\bin'));
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if (CurUninstallStep = usPostUninstall) and (not IsAdminInstallMode) then
  begin
    RemoveCliDirFromUserPath(ExpandConstant('{app}\bin'));
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'CrossPaste');
  end;
end;
