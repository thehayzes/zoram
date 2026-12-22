; Built in CI: iscc /DAppVersion=1.2.3 packaging\windows\atom.iss
#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
AppId={{6F0E5C1A-3B7D-4C55-9A52-A70D3E1B7C01}
AppName=Zoram
AppVersion={#AppVersion}
AppPublisher=Zoram
DefaultDirName={autopf}\ATom
DefaultGroupName=ATom
UninstallDisplayIcon={app}\atom.exe
OutputDir=..\..\dist
OutputBaseFilename=ATom-{#AppVersion}-windows-setup
SetupIconFile=..\..\crates\atom-app\assets\icon.ico
Compression=lzma2
SolidCompression=yes
PrivilegesRequired=lowest
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes

[Tasks]
Name: "autostart"; Description: "Start Zoram automatically when I sign in"; Flags: checkedonce

[Files]
Source: "..\..\target\release\atom.exe"; DestDir: "{app}"; Flags: ignoreversion
#ifdef VoiceRuntime
Source: "..\..\target\release\onnxruntime.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\target\release\onnxruntime_providers_shared.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\target\release\onnxruntime-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\target\release\onnxruntime-ThirdPartyNotices.txt"; DestDir: "{app}"; Flags: ignoreversion
#endif

[Icons]
Name: "{group}\Zoram"; Filename: "{app}\atom.exe"; Parameters: "--show"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "ATom"; ValueData: """{app}\atom.exe"""; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\atom.exe"; Description: "Start Zoram now"; Flags: nowait postinstall skipifsilent
; Silent updates started by ATom itself pass /update=1; relaunch the new version.
Filename: "{app}\atom.exe"; Flags: nowait; Check: IsUpdate

[Code]
function IsUpdate: Boolean;
begin
  Result := ExpandConstant('{param:update|0}') = '1';
end;
