; bEd's Windows installer (Inno Setup 6). tools/package-windows.ps1 -Installer
; compiles it after making the app folder, passing:
;   /DAppVersion=0.1.0 /DSourceDir=<the app folder> /DOutputDir=<target/dist>
;   /DOutputName=bEd-0.1.0-windows-x86_64-setup
;
; Installs for the current user by default (no administrator needed), into
; %LOCALAPPDATA%\Programs\bEd as package-windows.ps1 -Install does; the
; first page offers installing for all users instead. Adds a Start menu
; entry, an uninstaller in Settings > Apps, optionally a desktop shortcut
; and "Open with bEd" on files, folders and folder backgrounds, and
; registers bed.exe under App Paths so Win+R "bed" starts it.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceDir
  #error Pass /DSourceDir=<the app folder made by package-windows.ps1>
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif
#ifndef OutputName
  #define OutputName "bEd-setup"
#endif

[Setup]
; Never change AppId: upgrades and the uninstaller find bEd by it.
AppId={{5B0E3A7C-6C2D-4D8E-9C1B-2F7A9E4B6D31}
AppName=bEd
AppVersion={#AppVersion}
AppVerName=bEd {#AppVersion}
AppPublisher=bEd
AppPublisherURL=https://github.com/b3nten/bEd
AppSupportURL=https://github.com/b3nten/bEd/issues
DefaultDirName={autopf}\bEd
DefaultGroupName=bEd
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir={#OutputDir}
OutputBaseFilename={#OutputName}
SetupIconFile={#SourceDir}\bed.ico
UninstallDisplayIcon={app}\bed.ico
UninstallDisplayName=bEd
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; A running bEd is closed (and offered to reopen) rather than left holding
; bed.exe.
CloseApplications=yes
RestartApplications=no
ChangesAssociations=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; GroupDescription: "Shortcuts:"; Flags: unchecked
Name: "openwith"; Description: "Add ""Open with bEd"" to files and folders in File Explorer"; GroupDescription: "File Explorer:"

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\bEd"; Filename: "{app}\bed.exe"; IconFilename: "{app}\bed.ico"; WorkingDir: "{userdocs}"
Name: "{autodesktop}\bEd"; Filename: "{app}\bed.exe"; IconFilename: "{app}\bed.ico"; WorkingDir: "{userdocs}"; Tasks: desktopicon

[Registry]
; Win+R "bed", and other programs starting it by name.
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\bed.exe"; ValueType: string; ValueName: ""; ValueData: "{app}\bed.exe"; Flags: uninsdeletekey
; "Open with bEd": a file (its folder opens, with the file), a folder, and a
; folder's background.
Root: HKA; Subkey: "Software\Classes\*\shell\bEd"; ValueType: string; ValueName: ""; ValueData: "Open with bEd"; Tasks: openwith; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\*\shell\bEd"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\bed.ico"; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\*\shell\bEd\command"; ValueType: string; ValueName: ""; ValueData: """{app}\bed.exe"" ""%1"""; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\Directory\shell\bEd"; ValueType: string; ValueName: ""; ValueData: "Open with bEd"; Tasks: openwith; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Directory\shell\bEd"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\bed.ico"; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\Directory\shell\bEd\command"; ValueType: string; ValueName: ""; ValueData: """{app}\bed.exe"" ""%1"""; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\bEd"; ValueType: string; ValueName: ""; ValueData: "Open with bEd"; Tasks: openwith; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\bEd"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\bed.ico"; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\bEd\command"; ValueType: string; ValueName: ""; ValueData: """{app}\bed.exe"" ""%V"""; Tasks: openwith

[Run]
Filename: "{app}\bed.exe"; Description: "Open bEd"; Flags: nowait postinstall skipifsilent
