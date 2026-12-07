; Script de Inno Setup para DocUpload Fiscal & Nóminas
#define MyAppName "DocUpload"
#ifndef MyAppVersion
  #define MyAppVersion "0.0.0"
#endif
#define MyAppPublisher "Firma Fiscal ACD"
#define MyAppURL "https://github.com/Ivan395/docupload"
#define MyAppExeName "docu_ffacd.exe"

[Setup]
AppId={{5A87B41E-9C84-4861-917C-7FE8E36C2F7A}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
VersionInfoVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}
AppUpdatesURL={#MyAppURL}
DefaultDirName={autopf}\{#MyAppPublisher}\{#MyAppName}
DisableProgramGroupPage=yes
OutputDir=..\..\target\packages
OutputBaseFilename=DocuUpload-{#MyAppVersion}-windows-x86_64-setup
SetupIconFile=..\..\ui\assets\app_icon.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
CloseApplications=yes
RestartApplications=no
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
ArchitecturesInstallIn64BitMode=x64compatible

[Languages]
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\..\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\target\release\*.dll"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "..\..\ui\assets\app_icon.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppPublisher}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\app_icon.ico"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\app_icon.ico"; Tasks: desktopicon

[Run]
; Archivo de conexión del analista (conexion_docu_*.json) junto al instalador: se importa como el usuario
; que instala (no como administrador), para que quede en su %APPDATA%\DocUpload.
Filename: "{app}\{#MyAppExeName}"; Parameters: "--importar-conexion ""{code:ArchivoConexion}"""; StatusMsg: "Configurando la conexión al servidor..."; Flags: runasoriginaluser runhidden waituntilterminated; Check: HayArchivoConexion
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\{#MyAppExeName}"; Flags: nowait runasoriginaluser; Check: DebeRelanzar

[Code]
var
  RutaConexion: String;

{ Busca conexion_docu*.json en la carpeta desde la que se ejecuta el instalador. }
function HayArchivoConexion(): Boolean;
var
  Busqueda: TFindRec;
begin
  if RutaConexion = '' then
  begin
    if FindFirst(ExpandConstant('{src}\conexion_docu*.json'), Busqueda) then
    begin
      try
        RutaConexion := ExpandConstant('{src}\') + Busqueda.Name;
      finally
        FindClose(Busqueda);
      end;
    end;
  end;
  Result := RutaConexion <> '';
end;

function ArchivoConexion(Param: String): String;
begin
  Result := RutaConexion;
end;

function DebeRelanzar(): Boolean;
begin
  { Relanzar solo cuando la propia app ejecuta la actualizacion silenciosa con /RELAUNCH=1 }
  Result := WizardSilent and (ExpandConstant('{param:RELAUNCH|0}') = '1');
end;
