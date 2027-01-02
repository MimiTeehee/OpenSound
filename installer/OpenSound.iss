; Inno Setup 6 script for OpenSound (Windows x64)
#ifndef AppVersion
  #define AppVersion "0.7.4"
#endif

[Setup]
AppId={{4E7A2C91-8D5F-4A13-B6E2-9C1F3A7B5D20}
AppName=OpenSound
AppVersion={#AppVersion}
AppPublisher=MimiTeehee
AppPublisherURL=https://github.com/MimiTeehee/OpenSound
AppSupportURL=https://github.com/MimiTeehee/OpenSound/releases
AppUpdatesURL=https://github.com/MimiTeehee/OpenSound/releases
DefaultDirName={autopf}\OpenSound
DefaultGroupName=OpenSound
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
UninstallDisplayIcon={app}\OpenSound.exe
UninstallDisplayName=OpenSound
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ChangesEnvironment=yes
CloseApplications=yes
OutputDir=..\target\installer
OutputBaseFilename=OpenSound-v{#AppVersion}-Setup

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; GroupDescription: "Additional options:"; Flags: checkedonce
Name: "addtopath"; Description: "Add OpenSound to &PATH"; GroupDescription: "Additional options:"; Flags: checkedonce

[Files]
Source: "..\target\release\OpenSound.exe"; DestDir: "{app}"; DestName: "OpenSound.exe"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\OpenSound"; Filename: "{app}\OpenSound.exe"
Name: "{autodesktop}\OpenSound"; Filename: "{app}\OpenSound.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\OpenSound.exe"; Description: "{cm:LaunchProgram,OpenSound}"; Flags: nowait postinstall skipifsilent

[Code]
function EnvKeyPath(): string;
begin
  if IsAdminInstallMode then
    Result := 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
  else
    Result := 'Environment';
end;

function EnvRootKey(): Integer;
begin
  if IsAdminInstallMode then
    Result := HKEY_LOCAL_MACHINE
  else
    Result := HKEY_CURRENT_USER;
end;

function NormalizeDir(const S: string): string;
begin
  Result := Trim(S);
  while (Length(Result) > 0) and (Result[Length(Result)] = '\') do
    Delete(Result, Length(Result), 1);
  Result := Uppercase(Result);
end;

function PathContainsDir(const Paths, Target: string): Boolean;
var
  Remaining, Segment, NormTarget: string;
  P: Integer;
begin
  Result := False;
  NormTarget := NormalizeDir(Target);
  Remaining := Paths;
  while Length(Remaining) > 0 do
  begin
    P := Pos(';', Remaining);
    if P > 0 then
    begin
      Segment := Copy(Remaining, 1, P - 1);
      Delete(Remaining, 1, P);
    end
    else
    begin
      Segment := Remaining;
      Remaining := '';
    end;
    if (Length(Segment) > 0) and (NormalizeDir(Segment) = NormTarget) then
    begin
      Result := True;
      Exit;
    end;
  end;
end;

procedure EnvAddPath(const Dir: string);
var
  Paths: string;
begin
  if not RegQueryStringValue(EnvRootKey(), EnvKeyPath(), 'Path', Paths) then
    Paths := '';
  if PathContainsDir(Paths, Dir) then
    Exit;
  if (Length(Paths) > 0) and (Paths[Length(Paths)] <> ';') then
    Paths := Paths + ';';
  Paths := Paths + Dir;
  RegWriteExpandStringValue(EnvRootKey(), EnvKeyPath(), 'Path', Paths);
end;

procedure EnvRemovePath(const Dir: string);
var
  Paths, NewPaths, Remaining, Segment, NormTarget: string;
  P: Integer;
  Changed: Boolean;
begin
  if not RegQueryStringValue(EnvRootKey(), EnvKeyPath(), 'Path', Paths) then
    Exit;
  NormTarget := NormalizeDir(Dir);
  Remaining := Paths;
  NewPaths := '';
  Changed := False;
  while Length(Remaining) > 0 do
  begin
    P := Pos(';', Remaining);
    if P > 0 then
    begin
      Segment := Copy(Remaining, 1, P - 1);
      Delete(Remaining, 1, P);
    end
    else
    begin
      Segment := Remaining;
      Remaining := '';
    end;
    if (Length(Segment) > 0) and (NormalizeDir(Segment) = NormTarget) then
    begin
      Changed := True;
    end
    else if Length(Trim(Segment)) > 0 then
    begin
      if Length(NewPaths) > 0 then
        NewPaths := NewPaths + ';';
      NewPaths := NewPaths + Segment;
    end;
  end;
  if Changed then
    RegWriteExpandStringValue(EnvRootKey(), EnvKeyPath(), 'Path', NewPaths);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then
    EnvAddPath(ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    EnvRemovePath(ExpandConstant('{app}'));
end;
