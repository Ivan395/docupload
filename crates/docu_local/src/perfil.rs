//! Perfil local de un usuario del sistema operativo (sección 6): rutas de datos y DEK.
//!
//! | Componente | Ruta relativa a la raíz de datos |
//! |---|---|
//! | Base SQLite | `db/docupload.db` |
//! | Bóveda | `vault/objects/xx/yy/<uuid>.enc` |
//! | Logs | `logs/app.log.enc`, `logs/sync.log.enc` |
//! | Temporales | `tmp/` (se limpia al arrancar) |
//! | DEK envuelta | `llave.enc` |
//!
//! La raíz es `data_dir()` del usuario (`%LOCALAPPDATA%\DocUpload`, `~/Library/Application Support/DocUpload`,
//! `~/.local/share/docu_ffacd`) o `<carpeta del ejecutable>/data` en modo portable (`portable.mode`).

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::crypto::{self, Llave, ParamsArgon};
use crate::llavero::AlmacenLlaves;
use crate::{Error, Resultado};

/// Marca de modo portable junto al ejecutable.
pub const MARCA_PORTABLE: &str = "portable.mode";

#[derive(Clone, Debug)]
pub struct RutasPerfil {
    pub raiz: PathBuf,
}

impl RutasPerfil {
    pub fn new(raiz: impl Into<PathBuf>) -> Self {
        RutasPerfil { raiz: raiz.into() }
    }

    /// Raíz predeterminada del usuario actual (o la portable si existe la marca junto al ejecutable).
    pub fn predeterminada() -> Self {
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
                && dir.join(MARCA_PORTABLE).exists() {
                    return RutasPerfil::new(dir.join("data"));
                }
        RutasPerfil::new(data_dir())
    }

    pub fn db_dir(&self) -> PathBuf {
        self.raiz.join("db")
    }
    pub fn db(&self) -> PathBuf {
        self.db_dir().join("docupload.db")
    }
    pub fn db_nueva(&self) -> PathBuf {
        self.db_dir().join("docupload.db.nueva")
    }
    pub fn boveda(&self) -> PathBuf {
        self.raiz.join("vault")
    }
    pub fn logs(&self) -> PathBuf {
        self.raiz.join("logs")
    }
    pub fn tmp(&self) -> PathBuf {
        self.raiz.join("tmp")
    }
    pub fn llave_envuelta(&self) -> PathBuf {
        self.raiz.join("llave.enc")
    }
    pub fn credenciales(&self) -> PathBuf {
        self.raiz.join("credenciales.enc")
    }
    pub fn config_remota(&self) -> PathBuf {
        self.raiz.join("remote_config.enc")
    }
    pub fn candado(&self, nombre: &str) -> PathBuf {
        self.raiz.join(format!("{nombre}.lock"))
    }

    /// Identificador estable del perfil en el llavero (no revela la ruta).
    pub fn id_llavero(&self) -> String {
        let canon = std::fs::canonicalize(&self.raiz).unwrap_or_else(|_| self.raiz.clone());
        let h = Sha256::digest(canon.to_string_lossy().as_bytes());
        format!("perfil-{}", &hex::encode(h)[..24])
    }

    /// Crea las carpetas del perfil con permisos privados. No vacía `tmp/` porque también se llama desde
    /// ciclos de sincronización y `--sync-once`, mientras la ventana principal puede tener archivos en uso.
    pub fn preparar(&self) -> Resultado<()> {
        for d in [self.raiz.clone(), self.db_dir(), self.boveda(), self.logs(), self.tmp()] {
            std::fs::create_dir_all(&d)?;
            crate::permisos::carpeta_privada(&d);
        }
        Ok(())
    }

    /// Vacía `tmp/` (solo debe llamarse al arrancar o salir la instancia principal de la app).
    /// Lo que no se pueda borrar porque otro proceso lo tiene abierto se reintenta la próxima vez.
    pub fn vaciar_tmp(&self) {
        let Ok(entradas) = std::fs::read_dir(self.tmp()) else {
            return;
        };
        for e in entradas.flatten() {
            let p = e.path();
            let r = if p.is_dir() {
                std::fs::remove_dir_all(&p)
            } else {
                std::fs::remove_file(&p)
            };
            if let Err(err) = r {
                log::debug!("No se pudo borrar el temporal {}: {err}", p.display());
            }
        }
    }
}

fn env_no_vacia(n: &str) -> Option<PathBuf> {
    std::env::var_os(n).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Directorio de datos del usuario (igual que `paths::data_dir` de la app).
pub fn data_dir() -> PathBuf {
    if cfg!(target_os = "windows") {
        env_no_vacia("LOCALAPPDATA").map(|p| p.join("DocUpload")).unwrap_or_else(|| PathBuf::from("."))
    } else if cfg!(target_os = "macos") {
        env_no_vacia("HOME")
            .map(|h| h.join("Library").join("Application Support").join("DocUpload"))
            .unwrap_or_else(|| PathBuf::from("."))
    } else if let Some(x) = env_no_vacia("XDG_DATA_HOME") {
        x.join("docu_ffacd")
    } else {
        env_no_vacia("HOME")
            .map(|h| h.join(".local").join("share").join("docu_ffacd"))
            .unwrap_or_else(|| PathBuf::from("."))
    }
}

/// Origen de la contraseña maestra cuando hace falta (primera vez en el equipo o llavero perdido).
pub trait FuenteContrasena {
    fn contrasena_maestra(&mut self, motivo: &str) -> Option<String>;
}

impl<F: FnMut(&str) -> Option<String>> FuenteContrasena for F {
    fn contrasena_maestra(&mut self, motivo: &str) -> Option<String> {
        self(motivo)
    }
}

/// Obtiene la DEK del perfil (5.1, 5.2, 5.6):
/// 1. del llavero del sistema, sin preguntar nada;
/// 2. si no está, de `llave.enc` con la contraseña maestra (y la vuelve a guardar en el llavero);
/// 3. si no hay `llave.enc`, crea una DEK nueva, la envuelve y la guarda en ambos lados.
pub fn obtener_o_crear_dek(
    rutas: &RutasPerfil,
    llavero: &dyn AlmacenLlaves,
    fuente: &mut dyn FuenteContrasena,
    params: ParamsArgon,
) -> Resultado<Llave> {
    let id = rutas.id_llavero();
    let envuelta = rutas.llave_envuelta();
    let mut sin_llavero = false;
    match llavero.leer(&id) {
        Ok(Some(dek)) => {
            if envuelta.exists() {
                return Ok(dek);
            }
            // El llavero tiene la DEK pero falta llave.enc: se recrea si hay contraseña (si no, se sigue igual).
            if let Some(pw) = fuente.contrasena_maestra("Falta la copia de respaldo de la llave de este equipo.") {
                let sobre = crypto::envolver_dek(&pw, params, &dek)?;
                crate::permisos::escribir_privado_atomico(&envuelta, &sobre)?;
            }
            return Ok(dek);
        }
        Ok(None) => {}
        Err(e) => {
            sin_llavero = true;
            log::warn!("No se pudo leer el llavero del sistema: {e}");
        }
    }
    if envuelta.exists() {
        let sobre = std::fs::read(&envuelta)?;
        let mut motivo = "Escribe la contraseña maestra para abrir los datos de este equipo.".to_string();
        for _ in 0..5 {
            // Sin llave en el llavero (o sin llavero) y sin contraseña no canceló nadie: el aviso dice qué falta.
            let falta = if sin_llavero { Error::SinLlavero } else { Error::SinLlave };
            let pw = fuente.contrasena_maestra(&motivo).ok_or(falta)?;
            match crypto::desenvolver_dek(&pw, &sobre) {
                Ok(dek) => {
                    if let Err(e) = llavero.guardar(&id, &dek) {
                        log::warn!("No se pudo guardar la llave en el llavero del sistema: {e}");
                    }
                    return Ok(dek);
                }
                Err(Error::ContrasenaIncorrecta) => {
                    motivo = "La contraseña maestra no es correcta. Inténtalo de nuevo.".into();
                }
                Err(e) => return Err(e),
            }
        }
        return Err(Error::ContrasenaIncorrecta);
    }
    let pw = fuente
        .contrasena_maestra("Primera vez en este equipo: escribe la contraseña maestra que te dio el administrador.")
        .ok_or(Error::Cancelado)?;
    let dek = Llave::aleatoria();
    let sobre = crypto::envolver_dek(&pw, params, &dek)?;
    crate::permisos::escribir_privado_atomico(&envuelta, &sobre)?;
    if let Err(e) = llavero.guardar(&id, &dek) {
        log::warn!("No se pudo guardar la llave en el llavero del sistema: {e}");
    }
    Ok(dek)
}

/// DEK para trabajar sin servidor cuando aún no hay contraseña maestra (sin archivo de conexión): si el llavero
/// ya tiene una la usa; si no existe ni en el llavero ni en `llave.enc`, crea una nueva y la guarda SOLO en el
/// llavero del sistema. Al importar el archivo de conexión, `obtener_o_crear_dek` escribe `llave.enc` con la
/// contraseña maestra (rama "el llavero tiene la DEK pero falta llave.enc").
pub fn obtener_o_crear_dek_sin_contrasena(
    rutas: &RutasPerfil,
    llavero: &dyn AlmacenLlaves,
    fuente: &mut dyn FuenteContrasena,
    params: ParamsArgon,
) -> Resultado<Llave> {
    match obtener_o_crear_dek(rutas, llavero, fuente, params) {
        Err(Error::Cancelado) if !rutas.llave_envuelta().exists() => {
            let dek = Llave::aleatoria();
            // Nunca se usa una llave que no quedó guardada en ningún sitio.
            llavero.guardar(&rutas.id_llavero(), &dek)?;
            log::warn!(
                "Llave de datos creada solo en el llavero del sistema (sin contraseña maestra todavía): importa el archivo de conexión para respaldarla."
            );
            Ok(dek)
        }
        otro => otro,
    }
}

/// Reenvuelve la DEK con una contraseña maestra nueva (5.6): no recifra la base ni la bóveda.
pub fn cambiar_contrasena_maestra(rutas: &RutasPerfil, dek: &Llave, nueva: &str, params: ParamsArgon) -> Resultado<()> {
    let sobre = crypto::envolver_dek(nueva, params, dek)?;
    crate::permisos::escribir_privado_atomico(&rutas.llave_envuelta(), &sobre)?;
    Ok(())
}

/// Ruta de un archivo dentro de la raíz, para mensajes.
pub fn relativa<'a>(rutas: &RutasPerfil, p: &'a Path) -> std::borrow::Cow<'a, str> {
    p.strip_prefix(&rutas.raiz).unwrap_or(p).to_string_lossy()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llavero::LlaveroMemoria;

    #[test]
    fn primera_vez_luego_llavero_luego_contrasena() {
        let dir = tempfile::tempdir().unwrap();
        let rutas = RutasPerfil::new(dir.path().join("perfil"));
        rutas.preparar().unwrap();
        let llavero = LlaveroMemoria::default();
        // Primera vez sin llave.enc ni contraseña: Cancelado (sin crear nada).
        let r_inicial = obtener_o_crear_dek(&rutas, &llavero, &mut |_: &str| None, ParamsArgon::pruebas());
        assert!(matches!(r_inicial, Err(Error::Cancelado)));
        assert!(!rutas.llave_envuelta().exists());
        let mut pedidas = 0;
        let mut fuente = |_: &str| {
            pedidas += 1;
            Some("maestra".to_string())
        };
        let dek = obtener_o_crear_dek(&rutas, &llavero, &mut fuente, ParamsArgon::pruebas()).unwrap();
        assert!(rutas.llave_envuelta().exists());
        // Segunda vez: sale del llavero sin preguntar.
        let dek2 = obtener_o_crear_dek(&rutas, &llavero, &mut |_: &str| None, ParamsArgon::pruebas()).unwrap();
        assert_eq!(dek, dek2);
        // Llavero perdido: se recupera con la contraseña.
        let vacio = LlaveroMemoria::default();
        let mut intentos = vec!["mala".to_string(), "maestra".to_string()].into_iter();
        let dek3 = obtener_o_crear_dek(&rutas, &vacio, &mut |_: &str| intentos.next(), ParamsArgon::pruebas()).unwrap();
        assert_eq!(dek, dek3);
        assert_eq!(vacio.leer(&rutas.id_llavero()).unwrap(), Some(dek.clone()));
        // Sin llave en el llavero y sin contraseña: error SinLlave (no culpa a la persona).
        let r = obtener_o_crear_dek(&rutas, &LlaveroMemoria::default(), &mut |_: &str| None, ParamsArgon::pruebas());
        assert!(matches!(r, Err(Error::SinLlave)));
        // Cambio de contraseña: la DEK es la misma.
        cambiar_contrasena_maestra(&rutas, &dek, "nueva", ParamsArgon::pruebas()).unwrap();
        let mut f = |_: &str| Some("nueva".to_string());
        assert_eq!(obtener_o_crear_dek(&rutas, &LlaveroMemoria::default(), &mut f, ParamsArgon::pruebas()).unwrap(), dek);
    }

    #[test]
    fn sin_llavero_el_error_dice_que_falta() {
        struct Roto;
        impl AlmacenLlaves for Roto {
            fn leer(&self, _: &str) -> Resultado<Option<Llave>> {
                Err(Error::otro("sin servicio"))
            }
            fn guardar(&self, _: &str, _: &Llave) -> Resultado<()> {
                Err(Error::otro("sin servicio"))
            }
            fn borrar(&self, _: &str) -> Resultado<()> {
                Err(Error::otro("sin servicio"))
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let rutas = RutasPerfil::new(dir.path().join("perfil"));
        rutas.preparar().unwrap();
        let mut f = |_: &str| Some("maestra".to_string());
        let dek = obtener_o_crear_dek(&rutas, &Roto, &mut f, ParamsArgon::pruebas()).unwrap();
        // Con la contraseña sigue abriendo sin llavero; sin ella, el error no culpa a la persona.
        assert_eq!(obtener_o_crear_dek(&rutas, &Roto, &mut f, ParamsArgon::pruebas()).unwrap(), dek);
        let r = obtener_o_crear_dek(&rutas, &Roto, &mut |_: &str| None, ParamsArgon::pruebas());
        assert!(matches!(r, Err(Error::SinLlavero)));
    }

    #[test]
    fn dek_sin_contrasena_luego_se_respalda_al_importar() {
        let dir = tempfile::tempdir().unwrap();
        let rutas = RutasPerfil::new(dir.path().join("perfil"));
        rutas.preparar().unwrap();
        let llavero = LlaveroMemoria::default();
        // (a) Sin contraseña: se crea y queda solo en el llavero.
        let dek = obtener_o_crear_dek_sin_contrasena(&rutas, &llavero, &mut |_: &str| None, ParamsArgon::pruebas())
            .unwrap();
        assert!(!rutas.llave_envuelta().exists());
        assert_eq!(llavero.leer(&rutas.id_llavero()).unwrap(), Some(dek.clone()));
        let otra = obtener_o_crear_dek_sin_contrasena(&rutas, &llavero, &mut |_: &str| None, ParamsArgon::pruebas())
            .unwrap();
        assert_eq!(dek, otra);
        // (b) Al tener contraseña, se escribe llave.enc con la misma DEK.
        let mut f = |_: &str| Some("contraseña de prueba 123".to_string());
        let con_clave = obtener_o_crear_dek(&rutas, &llavero, &mut f, ParamsArgon::pruebas()).unwrap();
        assert_eq!(con_clave, dek);
        assert!(rutas.llave_envuelta().exists());
        // (c) Con llave.enc existente y llavero vacío, sin contraseña: no se crea una llave nueva y avisa SinLlave.
        let vacio = LlaveroMemoria::default();
        let r = obtener_o_crear_dek_sin_contrasena(&rutas, &vacio, &mut |_: &str| None, ParamsArgon::pruebas());
        assert!(matches!(r, Err(Error::SinLlave)));
        assert_eq!(vacio.leer(&rutas.id_llavero()).unwrap(), None);
    }

    #[test]
    fn preparar_no_toca_tmp() {
        let dir = tempfile::tempdir().unwrap();
        let rutas = RutasPerfil::new(dir.path());
        rutas.preparar().unwrap();
        let archivo = rutas.tmp().join("x.xlsx");
        std::fs::write(&archivo, b"claro").unwrap();
        let sub = rutas.tmp().join("entregables");
        std::fs::create_dir_all(&sub).unwrap();
        let en_sub = sub.join("v1.xlsx");
        std::fs::write(&en_sub, b"contenido").unwrap();

        rutas.preparar().unwrap();

        assert_eq!(std::fs::read(&archivo).unwrap(), b"claro");
        assert_eq!(std::fs::read(&en_sub).unwrap(), b"contenido");
    }

    #[test]
    fn vaciar_tmp_borra_todo() {
        let dir = tempfile::tempdir().unwrap();
        let rutas = RutasPerfil::new(dir.path());
        rutas.preparar().unwrap();
        std::fs::write(rutas.tmp().join("x.xlsx"), b"claro").unwrap();
        let sub = rutas.tmp().join("entregables");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("v1.xlsx"), b"contenido").unwrap();

        rutas.vaciar_tmp();

        assert!(rutas.tmp().exists());
        assert_eq!(std::fs::read_dir(rutas.tmp()).unwrap().count(), 0);
    }
}
