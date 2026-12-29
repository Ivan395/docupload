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
; El servidor central solo se alcanza por NordVPN (Meshnet). Marcada por defecto; no aparece si ya está instalado.
Name: "nordvpn"; Description: "Instalar NordVPN (necesario para conectarse al servidor central; se descarga de nordvpn.com)"; GroupDescription: "Conexión:"; Check: not NordVPNInstalado

[Dirs]
; Carpetas de máquina (análisis 5.2): perfiles registrados por cada cuenta y llaves del servicio de sincronización.
; Se conservan al desinstalar: sin las llaves no se podrían abrir las bases cifradas.
Name: "{commonappdata}\DocUpload"; Flags: uninsneveruninstall
Name: "{commonappdata}\DocUpload\perfiles"; Permissions: users-modify; Flags: uninsneveruninstall
; Analista asignado a la computadora (equipo\asignacion.json): la crea la primera cuenta (CREATOR OWNER) o el instalador.
Name: "{commonappdata}\DocUpload\equipo"; Flags: uninsneveruninstall
Name: "{commonappdata}\DocUpload\llaves"; Flags: uninsneveruninstall

[Files]
Source: "..\..\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\target\release\*.dll"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
; Bibliotecas de Microsoft Visual C++ que necesita el lector de escaneados (las prepara build_windows.bat).
Source: "..\..\target\vc_crt\*.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\ui\assets\app_icon.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppPublisher}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\app_icon.ico"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\app_icon.ico"; Tasks: desktopicon

[Run]
; Llaves: sin herencia, solo SYSTEM (S-1-5-18) y Administradores (S-1-5-32-544).
Filename: "{sys}\icacls.exe"; Parameters: """{commonappdata}\DocUpload\llaves"" /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F *S-1-5-32-544:(OI)(CI)F"; StatusMsg: "Protegiendo la carpeta de llaves..."; Flags: runhidden waituntilterminated
; Llave de máquina (análisis 5.2): la privada queda en llaves\ con DPAPI de máquina; con la pública, cada cuenta sella la
; llave de su perfil al abrir la app para que la tarea de SYSTEM pueda sincronizarlo sin sesión iniciada.
Filename: "{app}\{#MyAppExeName}"; Parameters: "--preparar-maquina"; StatusMsg: "Preparando la llave del equipo..."; Flags: runhidden waituntilterminated
; Sincronización cada 5 minutos como SYSTEM, también sin sesión iniciada; si el equipo estaba apagado, al encender (StartWhenAvailable).
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -Command ""$a = New-ScheduledTaskAction -Execute '{app}\{#MyAppExeName}' -Argument '--sync-once --todos-los-perfiles'; $t = New-ScheduledTaskTrigger -Once -At (Get-Date).Date -RepetitionInterval (New-TimeSpan -Minutes 5); $s = New-ScheduledTaskSettingsSet -StartWhenAvailable -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -MultipleInstances IgnoreNew -ExecutionTimeLimit (New-TimeSpan -Minutes 50); $p = New-ScheduledTaskPrincipal -UserId 'SYSTEM' -LogonType ServiceAccount -RunLevel Highest; Register-ScheduledTask -TaskPath '\DocUpload\' -TaskName 'Sincronizacion' -Description 'DocUpload: sincronizacion con el servidor central' -Action $a -Trigger $t -Settings $s -Principal $p -Force | Out-Null"""; StatusMsg: "Programando la sincronización..."; Flags: runhidden waituntilterminated
; Lector de documentos escaneados (175 MB) para todas las cuentas: lo descarga, verifica su huella y comprueba que
; carga. Si falla (sin internet), la app lo descarga después. En la actualización automática va en segundo plano
; para que la app vuelva a abrir enseguida.
Filename: "{app}\{#MyAppExeName}"; Parameters: "--instalar-lector"; StatusMsg: "Descargando el lector de documentos escaneados (175 MB, puede tardar unos minutos)..."; Flags: runhidden waituntilterminated; Check: not DebeRelanzar
Filename: "{app}\{#MyAppExeName}"; Parameters: "--instalar-lector"; Flags: runhidden nowait; Check: DebeRelanzar
; Asigna la computadora al analista del archivo (como administrador; también reasigna al reinstalar con otro archivo).
Filename: "{app}\{#MyAppExeName}"; Parameters: "--asignar-equipo ""{code:ArchivoConexion}"""; StatusMsg: "Asignando la computadora al analista..."; Flags: runhidden waituntilterminated; Check: HayArchivoConexion
; Archivo de conexión del analista (cred-server-remote-*.json o conexion_docu_*.json) junto al instalador: se importa como el usuario
; que instala (no como administrador), para que quede en su %APPDATA%\DocUpload.
Filename: "{app}\{#MyAppExeName}"; Parameters: "--importar-conexion ""{code:ArchivoConexion}"""; StatusMsg: "Configurando la conexión al servidor..."; Flags: runasoriginaluser runhidden waituntilterminated; Check: HayArchivoConexion
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent runasoriginaluser
Filename: "{app}\{#MyAppExeName}"; Flags: nowait runasoriginaluser; Check: DebeRelanzar

[UninstallDelete]
Type: filesandordirs; Name: "{app}\lector-ocr"

[UninstallRun]
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -Command ""Unregister-ScheduledTask -TaskPath '\DocUpload\' -TaskName 'Sincronizacion' -Confirm:$false -ErrorAction SilentlyContinue"""; Flags: runhidden waituntilterminated; RunOnceId: "QuitarTareaSync"

[Code]
const
  URL_NORDVPN = 'https://downloads.nordcdn.com/apps/windows/NordVPN/latest/NordVPNSetup.exe';
  PAGINA_NORDVPN = 'https://nordvpn.com/download/windows/';

var
  RutaConexion: String;
  NordVPNRecienInstalado: Boolean;

{ ¿Algún programa instalado cuyo nombre (DisplayName) contenga Texto? Revisa HKLM de 64 y 32 bits. }
function ProgramaInstalado(Texto: String): Boolean;
var
  Raices: array[0..1] of Integer;
  Subclaves: TArrayOfString;
  Nombre: String;
  r, i: Integer;
begin
  Result := False;
  Raices[0] := HKLM64;
  Raices[1] := HKLM32;
  for r := 0 to 1 do
    if RegGetSubkeyNames(Raices[r], 'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall', Subclaves) then
      for i := 0 to GetArrayLength(Subclaves) - 1 do
        if RegQueryStringValue(Raices[r], 'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\' + Subclaves[i], 'DisplayName', Nombre) then
          if Pos(Uppercase(Texto), Uppercase(Nombre)) > 0 then
          begin
            Result := True;
            Exit;
          end;
end;

function NordVPNInstalado(): Boolean;
begin
  Result := FileExists(ExpandConstant('{commonpf64}\NordVPN\NordVPN.exe'))
    or FileExists(ExpandConstant('{commonpf32}\NordVPN\NordVPN.exe'))
    or ProgramaInstalado('NordVPN');
end;

{ El instalador descargado debe tener firma Authenticode válida de Nord. }
function FirmaDeNordValida(Archivo: String): Boolean;
var
  Codigo: Integer;
begin
  Result := Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -ExecutionPolicy Bypass -Command "$f = Get-AuthenticodeSignature -LiteralPath ''' + Archivo + '''; ' +
    'if ($f.Status -eq ''Valid'' -and $f.SignerCertificate.Subject -match ''Nord'') { exit 0 } else { exit 1 }"',
    '', SW_HIDE, ewWaitUntilTerminated, Codigo) and (Codigo = 0);
end;

{ Descarga e instala NordVPN. Primero sin ventanas; si no queda instalado (y no es una instalación silenciosa),
  abre el instalador de NordVPN para que la persona lo complete. }
procedure InstalarNordVPN();
var
  Archivo: String;
  Codigo: Integer;
begin
  WizardForm.StatusLabel.Caption := 'Descargando NordVPN...';
  try
    DownloadTemporaryFile(URL_NORDVPN, 'NordVPNSetup.exe', '', nil);
  except
    Log('No se pudo descargar NordVPN: ' + GetExceptionMessage);
    if not WizardSilent then
      MsgBox('No se pudo descargar NordVPN (¿sin internet?).' + #13#10 +
             'Instálelo después desde ' + PAGINA_NORDVPN, mbInformation, MB_OK);
    Exit;
  end;
  Archivo := ExpandConstant('{tmp}\NordVPNSetup.exe');
  if not FirmaDeNordValida(Archivo) then
  begin
    Log('El instalador de NordVPN descargado no tiene una firma válida de Nord; no se ejecuta.');
    if not WizardSilent then
      MsgBox('El instalador de NordVPN descargado no tiene una firma válida y no se ejecutó.' + #13#10 +
             'Instálelo desde ' + PAGINA_NORDVPN, mbError, MB_OK);
    Exit;
  end;
  WizardForm.StatusLabel.Caption := 'Instalando NordVPN...';
  Exec(Archivo, '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP-', '', SW_HIDE, ewWaitUntilTerminated, Codigo);
  if (not NordVPNInstalado()) and (not WizardSilent) then
    Exec(Archivo, '', '', SW_SHOWNORMAL, ewWaitUntilTerminated, Codigo);
  NordVPNRecienInstalado := NordVPNInstalado();
  if not NordVPNRecienInstalado then
  begin
    Log('NordVPN no quedó instalado (código ' + IntToStr(Codigo) + ').');
    if not WizardSilent then
      MsgBox('NordVPN no quedó instalado. Instálelo desde ' + PAGINA_NORDVPN, mbInformation, MB_OK);
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('nordvpn') and (not NordVPNInstalado()) then
    InstalarNordVPN();
  if (CurStep = ssDone) and NordVPNRecienInstalado and (not WizardSilent) then
    MsgBox('NordVPN quedó instalado.' + #13#10#13#10 +
           'Para conectarse al servidor: abra NordVPN, inicie sesión con la cuenta de la oficina y active Meshnet.',
           mbInformation, MB_OK);
end;

{ Busca el primer archivo que cumpla Patron en la carpeta del instalador. }
function BuscarEnOrigen(Patron: String): String;
var
  Busqueda: TFindRec;
begin
  Result := '';
  if FindFirst(ExpandConstant('{src}\') + Patron, Busqueda) then
  begin
    try
      Result := ExpandConstant('{src}\') + Busqueda.Name;
    finally
      FindClose(Busqueda);
    end;
  end;
end;

{ Busca cred-server-remote*.json o conexion_docu*.json junto al instalador. }
function HayArchivoConexion(): Boolean;
begin
  if RutaConexion = '' then
    RutaConexion := BuscarEnOrigen('cred-server-remote*.json');
  if RutaConexion = '' then
    RutaConexion := BuscarEnOrigen('conexion_docu*.json');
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
