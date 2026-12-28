; The Windows installer of `a`. Build: iscc /DVersion=0.1.0 /DExe=path\a.exe a.iss
[Setup]
AppId={{6E0B3C0A-1F0B-4C57-9C0E-6B0F6D9B5A41}
AppName=a
AppVersion={#Version}
AppVerName=a {#Version}
AppPublisher=Cyronius
AppPublisherURL=https://github.com/Cyronius/terminal-chat
DefaultDirName={localappdata}\Programs\a
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
DisableDirPage=yes
DisableProgramGroupPage=yes
ChangesEnvironment=yes
; `a` runs in each open terminal, and Setup must never close them.
CloseApplications=no
RestartApplications=no
UninstallDisplayIcon={app}\a.exe
OutputDir=.
OutputBaseFilename=a-setup-{#Version}
WizardStyle=modern
SolidCompression=yes

[Files]
Source: "{#Exe}"; DestDir: "{app}"; DestName: "a.exe"; Flags: ignoreversion
Source: "..\..\LICENSE-MIT"; DestDir: "{app}"
Source: "..\..\LICENSE-APACHE"; DestDir: "{app}"
Source: "..\..\THIRD-PARTY-LICENSES.txt"; DestDir: "{app}"

[Registry]
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Check: NotInPath

[Run]
Filename: "{app}\a.exe"; Parameters: "--startup on"; Description: "Start `a` in each new terminal window"; Flags: postinstall skipifsilent; Check: IsFirst

[UninstallDelete]
Type: files; Name: "{app}\a.old-*.exe"
Type: dirifempty; Name: "{app}"

[Code]
var
  First: Boolean;

function IsFirst: Boolean;
begin
  Result := First;
end;

function UserPath: String;
begin
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', Result) then
    Result := '';
end;

function NotInPath: Boolean;
begin
  Result := Pos(';' + Lowercase(ExpandConstant('{app}')) + ';', ';' + Lowercase(UserPath) + ';') = 0;
end;

{ Windows cannot replace or delete a program that runs, but it can rename it. }
function MoveAway(Target: String): Boolean;
var
  N: Integer;
begin
  Result := True;
  if not FileExists(ExpandConstant('{app}\a.exe')) or DeleteFile(ExpandConstant('{app}\a.exe')) then
    exit;
  for N := 1 to 99 do
    if not FileExists(Target + IntToStr(N) + '.exe') then
      if RenameFile(ExpandConstant('{app}\a.exe'), Target + IntToStr(N) + '.exe') then
        exit;
  Result := False;
end;

procedure DeleteOld;
var
  F: TFindRec;
begin
  if FindFirst(ExpandConstant('{app}\a.old-*.exe'), F) then
  try
    repeat
      DeleteFile(ExpandConstant('{app}\') + F.Name);
    until not FindNext(F);
  finally
    FindClose(F);
  end;
end;

procedure CurStepChanged(Step: TSetupStep);
begin
  if Step = ssInstall then begin
    First := not FileExists(ExpandConstant('{app}\a.exe'));
    DeleteOld;
    MoveAway(ExpandConstant('{app}\a.old-'));
  end;
end;

procedure LeavePath;
var
  P, App: String;
  At: Integer;
begin
  P := ';' + UserPath + ';';
  App := ';' + ExpandConstant('{app}') + ';';
  At := Pos(Lowercase(App), Lowercase(P));
  if At = 0 then
    exit;
  Delete(P, At, Length(App) - 1);
  P := Copy(P, 2, Length(P) - 2);
  RegWriteExpandStringValue(HKCU, 'Environment', 'Path', P);
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Code: Integer;
begin
  if Step = usUninstall then begin
    Exec(ExpandConstant('{app}\a.exe'), '--startup off', '', SW_HIDE, ewWaitUntilTerminated, Code);
    LeavePath;
    { To Temp, because the program folder must go away while old windows still run it. }
    MoveAway(ExpandConstant('{%TEMP}\a-old-'));
    if not UninstallSilent then
      if MsgBox('Do you also want to delete the settings and the downloaded engines of a? Your models in .models stay.', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then begin
        DelTree(ExpandConstant('{userappdata}\a'), True, True, True);
        DelTree(ExpandConstant('{localappdata}\a'), True, True, True);
      end;
  end;
end;
