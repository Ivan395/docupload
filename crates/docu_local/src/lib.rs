//! Capa local de DocUpload (migración a operación 100 % local).
//!
//! - [`runtime`]: runtime Tokio global para usar `sqlx` desde los hilos síncronos de la app (7.2).
//! - [`sqlite`]: apertura de la base SQLite cifrada con SQLCipher, pragmas y verificación del cifrado (7.1).

pub mod aplicar;
pub mod boveda;
pub mod config;
pub mod crypto;
pub mod equipo;
pub mod esquema;
pub mod fs_util;
pub mod funciones;
pub mod hidratacion;
pub mod inicio;
pub mod llavero;
pub mod logs;
pub mod maquina;
pub mod motor;
pub mod perfil;
pub mod permisos;
pub mod remoto;
pub mod runtime;
pub mod scram;
pub mod sqlite;
pub mod sync;
pub mod valores;

pub use sqlite::BaseLocal;
/// La app usa el mismo `sqlx` (y por lo tanto el mismo SQLCipher) que esta capa.
pub use sqlx;

/// Error de la capa local.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("base de datos: {0}")]
    Sql(#[from] sqlx::Error),
    #[error("E/S: {0}")]
    Io(#[from] std::io::Error),
    #[error("La base '{0}' no se puede abrir con la llave de este equipo (llave incorrecta o archivo dañado).")]
    LlaveIncorrecta(String),
    #[error("No se pudo descifrar: la llave no corresponde o el archivo fue alterado.")]
    Descifrado,
    #[error("La contraseña maestra no es correcta.")]
    ContrasenaIncorrecta,
    #[error("Sin conexión con el servidor: {0}")]
    SinConexion(String),
    #[error("La versión del servidor no coincide con la de la aplicación: {0}")]
    VersionServidor(String),
    #[error("Otra parte del programa ya está preparando la base local en este equipo.")]
    EnCurso,
    #[error("Operación cancelada por el usuario.")]
    Cancelado,
    #[error(
        "El llavero del sistema no está disponible y ahí se guarda la llave de este equipo. Instala o activa GNOME Keyring o KWallet, vuelve a iniciar sesión y abre DocuUpload; o deja tu archivo de conexión en la carpeta Descargas"
    )]
    SinLlavero,
    #[error(
        "La llave de los datos de este equipo no está en el llavero del sistema. Desbloquea el llavero y pulsa Reintentar; o deja tu archivo de conexión en la carpeta Descargas"
    )]
    SinLlave,
    #[error("{0}")]
    Otro(String),
}

pub type Resultado<T> = std::result::Result<T, Error>;

impl Error {
    pub fn otro(m: impl Into<String>) -> Self {
        Error::Otro(m.into())
    }
}
