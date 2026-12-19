#ifndef AppVersion
  #define AppVersion "1.0.0"
#endif

#ifndef DistDir
  #define DistDir "..\dist"
#endif

[Setup]
AppId={{8F6A52C1-4B27-4E93-A1C9-63F2E49D7B10}
AppName=OpenXiaomiBuds
AppVersion={#AppVersion}
AppPublisher=OpenXiaomiBuds Contributors
AppPublisherURL=https://github.com/marquis-ng/OpenXiaomiBuds
DefaultDirName={localappdata}\Programs\OpenXiaomiBuds
DefaultGroupName=OpenXiaomiBuds
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\target\installer
OutputBaseFilename=OpenXiaomiBuds-Setup
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
AppMutex=Local\OpenXiaomiBuds.SingleInstance
CloseApplications=force
UninstallDisplayIcon={app}\OpenXiaomiBuds.exe

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#DistDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\OpenXiaomiBuds"; Filename: "{app}\OpenXiaomiBuds.exe"; AppUserModelID: "OpenXiaomiBuds.App"
Name: "{autodesktop}\OpenXiaomiBuds"; Filename: "{app}\OpenXiaomiBuds.exe"; AppUserModelID: "OpenXiaomiBuds.App"; Tasks: desktopicon

[Run]
Filename: "{app}\OpenXiaomiBuds.exe"; Description: "{cm:LaunchProgram,OpenXiaomiBuds}"; Flags: nowait postinstall skipifsilent
