; Charon's setup. Build: iscc /DAppVersion=0.20.0 installer\charon.iss  ->  target\setup\charon-setup.exe
; Later versions arrive through Charon's own updater, which replaces charon.exe in place.
[Setup]
; Never change AppId: it's how Windows knows a newer setup is the same app (also in selfupdate.rs).
AppId={{7C1B5E0A-3F0D-4E57-9B1C-5D0C4A9E2F61}
AppName=Charon
AppVersion={#AppVersion}
AppVerName=Charon
AppPublisher=Charon
AppPublisherURL=https://lleoparden.github.io/charon/
DefaultDirName={autopf}\Charon
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
AppMutex=Local\CharonSingleInstance
UninstallDisplayIcon={app}\charon.exe
SetupIconFile=..\app\assets\charon.ico
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
OutputDir=..\target\setup
OutputBaseFilename=charon-setup
VersionInfoVersion={#AppVersion}

[Tasks]
Name: desktop; Description: "Put a shortcut on the desktop"; Flags: unchecked

[InstallDelete]
; A Start menu entry made earlier for a charon.exe in some other folder: search would show two.
Type: files; Name: "{userprograms}\Charon.lnk"

[Files]
Source: "..\target\release\charon.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Charon"; Filename: "{app}\charon.exe"; Comment: "Free up your C: drive"
Name: "{autodesktop}\Charon"; Filename: "{app}\charon.exe"; Comment: "Free up your C: drive"; Tasks: desktop

[Run]
Filename: "{app}\charon.exe"; Parameters: "--installed"; Flags: runhidden
Filename: "{app}\charon.exe"; Description: "Open Charon"; Flags: postinstall nowait skipifsilent runascurrentuser

[UninstallRun]
Filename: "{app}\charon.exe"; Parameters: "--uninstalling"; Flags: runhidden; RunOnceId: "CharonExtras"

[UninstallDelete]
Type: files; Name: "{app}\charon.exe.old"
Type: files; Name: "{app}\charon.exe.new"
