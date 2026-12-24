//! Bóveda local cifrada (D4, sección 8).
//!
//! ```text
//! vault/
//! ├── objects/<aa>/<bb>/<uuid>.enc   # reparto por los 4 últimos caracteres del UUID (la parte aleatoria de un v7)
//! └── staging/<uuid>.enc.tmp          # escritura atómica: .tmp → sync_all → rename
//! ```
//!
//! Formato del `.enc`: `"DCV2" | sal[16] | flujo cifrado` (ver [`crate::crypto::cifrar_flujo`]).
//! Llave por archivo: `HKDF(K_vault, "obj" | sal | uuid)`; AAD = uuid. Así un archivo no puede pasar por otro.
//!
//! El índice (`vault_objects`) vive en la base: ver las funciones `registrar_*`/`marcar_*`.

use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use rand::TryRng;
use sha2::{Digest, Sha256};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::crypto::{self, Llave};
use crate::{Error, Resultado};

const MAGIA: &[u8; 4] = b"DCV2";

/// Categorías de objetos (8.3).
pub const CATEGORIA_CEDULAS: &str = "Cedulas_de_cuotas";
pub const CATEGORIA_NOMINAS: &str = "Nominas";
pub const CATEGORIA_ENTREGABLES: &str = "Entregables";
pub const CATEGORIA_DOCUMENTOS: &str = "Documentos";
pub const CATEGORIA_MEMBRETES: &str = "Membretes";

#[derive(Clone, Debug)]
pub struct Boveda {
    raiz: PathBuf,
    llave: Llave,
}

/// Resultado de guardar un objeto: hash y tamaño del contenido en claro.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjetoGuardado {
    pub id: Uuid,
    pub sha256: String,
    pub size_bytes: u64,
}

struct LectorConHash<R> {
    r: R,
    h: Sha256,
    n: u64,
}

impl<R: Read> Read for LectorConHash<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let k = self.r.read(buf)?;
        self.h.update(&buf[..k]);
        self.n += k as u64;
        Ok(k)
    }
}

impl Boveda {
    /// `raiz` = `<perfil>/vault`; `dek` = DEK del perfil (la llave de la bóveda se deriva con HKDF).
    pub fn new(raiz: impl Into<PathBuf>, dek: &Llave) -> Self {
        Boveda { raiz: raiz.into(), llave: dek.derivar(crypto::ETIQUETA_BOVEDA) }
    }

    pub fn ruta_objeto(&self, id: &Uuid) -> PathBuf {
        let s = id.simple().to_string();
        let n = s.len();
        self.raiz.join("objects").join(&s[n - 4..n - 2]).join(&s[n - 2..]).join(format!("{s}.enc"))
    }

    fn llave_archivo(&self, sal: &[u8; 16], id: &Uuid) -> Llave {
        let mut etiqueta = Vec::with_capacity(3 + 16 + 16);
        etiqueta.extend_from_slice(b"obj");
        etiqueta.extend_from_slice(sal);
        etiqueta.extend_from_slice(id.as_bytes());
        // La etiqueta de HKDF es texto: se usa su hex (determinista).
        self.llave.derivar(&hex::encode(etiqueta))
    }

    pub fn existe(&self, id: &Uuid) -> bool {
        self.ruta_objeto(id).exists()
    }

    /// Cifra el contenido de `entrada` como el objeto `id` (escritura atómica). Calcula sha256 y tamaño.
    pub fn guardar<R: Read>(&self, id: &Uuid, entrada: R) -> Resultado<ObjetoGuardado> {
        let destino = self.ruta_objeto(id);
        let staging = self.raiz.join("staging");
        std::fs::create_dir_all(&staging)?;
        std::fs::create_dir_all(destino.parent().unwrap())?;
        crate::permisos::carpeta_privada(&self.raiz);
        let tmp = staging.join(format!("{}.{}.enc.tmp", id.simple(), Uuid::now_v7().simple()));
        let mut sal = [0u8; 16];
        rand::rngs::SysRng.try_fill_bytes(&mut sal).expect("entropía del sistema");
        let mut lector = LectorConHash { r: entrada, h: Sha256::new(), n: 0 };
        let res_escritura = (|| -> Resultado<()> {
            let mut o = std::fs::OpenOptions::new();
            o.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                o.mode(0o600);
            }
            let f = o.open(&tmp)?;
            let mut w = BufWriter::new(f);
            w.write_all(MAGIA)?;
            w.write_all(&sal)?;
            crypto::cifrar_flujo(&self.llave_archivo(&sal, id), id.as_bytes(), &mut lector, &mut w)?;
            let f = w.into_inner().map_err(|e| Error::Io(e.into_error()))?;
            f.sync_all()?;
            drop(f);
            Ok(())
        })();
        if let Err(e) = res_escritura {
            let _ = crate::fs_util::eliminar_archivo_seguro(&tmp);
            return Err(e);
        }
        crate::fs_util::renombrar_seguro(&tmp, &destino)?;
        Ok(ObjetoGuardado { id: *id, sha256: hex::encode(lector.h.finalize()), size_bytes: lector.n })
    }

    pub fn guardar_bytes(&self, id: &Uuid, datos: &[u8]) -> Resultado<ObjetoGuardado> {
        self.guardar(id, datos)
    }

    /// Descifra el objeto hacia `salida`. Devuelve el sha256 del contenido en claro.
    pub fn leer_hacia<W: Write>(&self, id: &Uuid, salida: W) -> Resultado<String> {
        let f = std::fs::File::open(self.ruta_objeto(id)).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Error::otro(format!("El archivo {id} no está en la bóveda de este equipo (pendiente de descarga)."))
            } else {
                e.into()
            }
        })?;
        let mut r = BufReader::new(f);
        let mut cab = [0u8; 4 + 16];
        r.read_exact(&mut cab).map_err(|_| Error::otro("objeto de la bóveda truncado"))?;
        if &cab[..4] != MAGIA {
            return Err(Error::otro("el archivo no es un objeto de la bóveda"));
        }
        let sal: [u8; 16] = cab[4..].try_into().unwrap();
        struct EscritorConHash<W> {
            w: W,
            h: Sha256,
        }
        impl<W: Write> Write for EscritorConHash<W> {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                let n = self.w.write(b)?;
                self.h.update(&b[..n]);
                Ok(n)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                self.w.flush()
            }
        }
        let mut e = EscritorConHash { w: salida, h: Sha256::new() };
        crypto::descifrar_flujo(&self.llave_archivo(&sal, id), id.as_bytes(), r, &mut e)?;
        Ok(hex::encode(e.h.finalize()))
    }

    /// Descifra en memoria (8.4: se prefiere a escribir temporales en claro).
    pub fn leer_bytes(&self, id: &Uuid) -> Resultado<Zeroizing<Vec<u8>>> {
        let mut v = Vec::new();
        self.leer_hacia(id, &mut v)?;
        Ok(Zeroizing::new(v))
    }

    /// "Guardar como..." (D24): copia en claro donde elija el usuario, de forma atómica.
    pub fn exportar(&self, id: &Uuid, destino: &Path) -> Resultado<String> {
        let nombre_tmp = format!(
            ".{}.{}.docu-tmp",
            destino.file_name().and_then(|n| n.to_str()).unwrap_or("export"),
            Uuid::now_v7().simple()
        );
        let tmp = match destino.parent() {
            Some(padre) if !padre.as_os_str().is_empty() => padre.join(nombre_tmp),
            _ => PathBuf::from(nombre_tmp),
        };
        let res_sha = (|| -> Resultado<String> {
            let f = std::fs::File::create(&tmp)?;
            let mut w = BufWriter::new(f);
            let sha = self.leer_hacia(id, &mut w)?;
            let f = w.into_inner().map_err(|e| Error::Io(e.into_error()))?;
            f.sync_all()?;
            drop(f);
            Ok(sha)
        })();
        let sha = match res_sha {
            Ok(s) => s,
            Err(e) => {
                let _ = crate::fs_util::eliminar_archivo_seguro(&tmp);
                return Err(e);
            }
        };
        crate::fs_util::renombrar_seguro(&tmp, destino)?;
        Ok(sha)
    }

    pub fn eliminar(&self, id: &Uuid) -> Resultado<()> {
        crate::fs_util::eliminar_archivo_seguro(&self.ruta_objeto(id))?;
        Ok(())
    }
}

/// Fila de `vault_objects`.
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct ObjetoIndice {
    pub id: Uuid,
    pub s3_key: String,
    pub categoria: String,
    pub sha256: String,
    pub size_bytes: i64,
    pub nombre_original: String,
    pub estado: String,
    pub sync_state: String,
}

/// Guarda el contenido en la bóveda y lo registra para subirlo (`PENDIENTE_SUBIDA`).
pub async fn registrar_nuevo<R: Read>(
    base: &crate::BaseLocal,
    boveda: &Boveda,
    s3_key: &str,
    categoria: &str,
    nombre_original: &str,
    entrada: R,
) -> Resultado<ObjetoGuardado> {
    let id = Uuid::now_v7();
    let g = boveda.guardar(&id, entrada)?;
    let r = sqlx::query(
        "INSERT INTO vault_objects (id, s3_key, categoria, sha256, size_bytes, nombre_original, estado, sync_state)
         VALUES (?, ?, ?, ?, ?, ?, 'ACTIVO', 'PENDIENTE_SUBIDA')
         ON CONFLICT (s3_key) DO UPDATE SET id = excluded.id, sha256 = excluded.sha256, size_bytes = excluded.size_bytes,
             nombre_original = excluded.nombre_original, estado = 'ACTIVO', sync_state = 'PENDIENTE_SUBIDA',
             local_present = 1, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now')",
    )
    .bind(id)
    .bind(s3_key)
    .bind(categoria)
    .bind(&g.sha256)
    .bind(g.size_bytes as i64)
    .bind(nombre_original)
    .execute(&base.escritura)
    .await;
    if let Err(e) = r {
        let _ = boveda.eliminar(&id);
        return Err(e.into());
    }
    Ok(g)
}

/// Registra un objeto que existe en el servidor y aún no está en este equipo (`PENDIENTE_BAJADA`).
/// Si ya hay un objeto local con ese `s3_key` y el mismo sha256, no hace nada.
pub async fn registrar_pendiente_bajada<'e, E: sqlx::SqliteExecutor<'e>>(
    ex: E,
    s3_key: &str,
    categoria: &str,
    sha256: Option<&str>,
    nombre_original: &str,
) -> Resultado<()> {
    sqlx::query(
        "INSERT INTO vault_objects (id, s3_key, categoria, sha256, size_bytes, nombre_original, estado, sync_state, local_present)
         VALUES (?, ?, ?, ?, 0, ?, 'ACTIVO', 'PENDIENTE_BAJADA', 0)
         ON CONFLICT (s3_key) DO UPDATE SET sync_state = 'PENDIENTE_BAJADA', local_present = 0, sha256 = excluded.sha256
         WHERE vault_objects.sha256 IS NOT excluded.sha256 OR vault_objects.local_present = 0",
    )
    .bind(Uuid::now_v7())
    .bind(s3_key)
    .bind(categoria)
    .bind(sha256.unwrap_or(""))
    .bind(nombre_original)
    .execute(ex)
    .await?;
    Ok(())
}

/// Busca el objeto por su `s3_key`.
pub async fn buscar_por_llave(base: &crate::BaseLocal, s3_key: &str) -> Resultado<Option<ObjetoIndice>> {
    Ok(sqlx::query_as::<_, ObjetoIndice>(
        "SELECT id, s3_key, categoria, sha256, size_bytes, nombre_original, estado, sync_state FROM vault_objects WHERE s3_key = ?",
    )
    .bind(s3_key)
    .fetch_optional(&base.lectura)
    .await?)
}

/// SQL para mandar un objeto a la papelera (8.4) sin copiar bytes: `s3_key` pasa a la ubicación en la papelera
/// (`?1`) y `trash_s3_key` guarda la ubicación anterior, de donde la sincronización lo mueve en RustFS. Así la
/// clave original queda libre por si se vuelve a subir un archivo con el mismo nombre. Parámetros: `?1` destino,
/// `?2` clave actual. Lo usan esta capa y la app (`src/rustfs.rs`).
pub const SQL_A_PAPELERA: &str = "UPDATE vault_objects SET estado = 'TRASH', trash_s3_key = s3_key, s3_key = ?1,
     sync_state = 'PENDIENTE_TRASH',
     updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now')
     WHERE s3_key = ?2 AND estado = 'ACTIVO'";

/// Subcarpetas de categoría dentro de una revisión (`<Cliente>/<RP>/<Revisión>/<Subcarpeta>/...`).
const SUBCARPETAS: [&str; 3] = [CATEGORIA_CEDULAS, CATEGORIA_NOMINAS, CATEGORIA_ENTREGABLES];

/// Ubicación en la papelera de un archivo suelto: `.../<Subcarpeta>/Trash/<resto>` (como la app de siempre) o, si
/// la clave no tiene subcarpeta de categoría, `Trash/<clave>`.
pub fn llave_papelera(s3_key: &str) -> String {
    let normalizada = crate::fs_util::normalizar_clave_remota(s3_key);
    for sub in SUBCARPETAS {
        let aguja = format!("/{sub}/");
        if let Some(pos) = normalizada.find(&aguja) {
            let (antes, despues) = normalizada.split_at(pos + aguja.len());
            return format!("{antes}Trash/{despues}");
        }
    }
    format!("Trash/{normalizada}")
}

/// Claves de RustFS que no son archivos de la app: carpetas, marcadores `.keep`, papelera y staging.
pub fn llave_ignorada(s3_key: &str) -> bool {
    let cruda = s3_key.replace('\\', "/");
    if cruda.is_empty() || cruda.ends_with('/') {
        return true;
    }
    let l = crate::fs_util::normalizar_clave_remota(s3_key).to_lowercase();
    l.is_empty()
        || l.ends_with('/')
        || l == ".keep"
        || l.ends_with("/.keep")
        || l.starts_with("trash/")
        || l.contains("/trash/")
        || l.starts_with(".staging_")
        || l.contains("/.staging_")
}

/// Mueve a la papelera (8.4): cambia el índice sin copiar bytes; la sincronización lo replica en RustFS.
pub async fn mover_a_papelera(base: &crate::BaseLocal, s3_key: &str, trash_s3_key: &str) -> Resultado<()> {
    sqlx::query(SQL_A_PAPELERA).bind(trash_s3_key).bind(s3_key).execute(&base.escritura).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guarda_lee_exporta_y_no_deja_claro() {
        let dir = tempfile::tempdir().unwrap();
        let dek = Llave::aleatoria();
        let b = Boveda::new(dir.path().join("vault"), &dek);
        let id = Uuid::now_v7();
        let datos: Vec<u8> = b"%PDF-1.7 cedula del IMSS ".iter().cycle().take(200_000).copied().collect();
        let g = b.guardar_bytes(&id, &datos).unwrap();
        assert_eq!(g.size_bytes, datos.len() as u64);
        assert_eq!(g.sha256, hex::encode(Sha256::digest(&datos)));
        let crudo = std::fs::read(b.ruta_objeto(&id)).unwrap();
        assert!(!crudo.windows(8).any(|w| w == b"%PDF-1.7"));
        assert_eq!(b.leer_bytes(&id).unwrap().as_slice(), datos.as_slice());
        let destino = dir.path().join("entrega.pdf");
        assert_eq!(b.exportar(&id, &destino).unwrap(), g.sha256);
        assert_eq!(std::fs::read(&destino).unwrap(), datos);
        // Otro objeto con los mismos bytes cifrados no se puede descifrar como éste (AAD = uuid).
        let otro = Uuid::now_v7();
        std::fs::create_dir_all(b.ruta_objeto(&otro).parent().unwrap()).unwrap();
        std::fs::copy(b.ruta_objeto(&id), b.ruta_objeto(&otro)).unwrap();
        assert!(b.leer_bytes(&otro).is_err());
        // Otra DEK no descifra.
        assert!(Boveda::new(dir.path().join("vault"), &Llave::aleatoria()).leer_bytes(&id).is_err());
        b.eliminar(&id).unwrap();
        assert!(!b.existe(&id));
        assert!(std::fs::read_dir(dir.path().join("vault").join("staging")).unwrap().next().is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn indice_de_la_boveda() {
        let dir = tempfile::tempdir().unwrap();
        let base = crate::BaseLocal::abrir(&dir.path().join("db"), &crate::sqlite::LlaveBase::new([1; 32]), true).await.unwrap();
        let mut c = base.escritura.acquire().await.unwrap();
        crate::esquema::aplicar_esquema(&mut c, &Uuid::now_v7()).await.unwrap();
        drop(c);
        let b = Boveda::new(dir.path().join("vault"), &Llave::aleatoria());
        let g = registrar_nuevo(&base, &b, "CLIENTE/RP/REV/Cedulas_de_cuotas/a.pdf", CATEGORIA_CEDULAS, "a.pdf", &b"abc"[..])
            .await
            .unwrap();
        let o = buscar_por_llave(&base, "CLIENTE/RP/REV/Cedulas_de_cuotas/a.pdf").await.unwrap().unwrap();
        assert_eq!((o.id, o.sync_state.as_str(), o.size_bytes), (g.id, "PENDIENTE_SUBIDA", 3));
        registrar_pendiente_bajada(&base.escritura, "OTRO/x.pdf", CATEGORIA_CEDULAS, Some("ff"), "x.pdf").await.unwrap();
        let o = buscar_por_llave(&base, "OTRO/x.pdf").await.unwrap().unwrap();
        assert_eq!(o.sync_state, "PENDIENTE_BAJADA");
        let papelera = llave_papelera("CLIENTE/RP/REV/Cedulas_de_cuotas/2025/a.pdf");
        assert_eq!(papelera, "CLIENTE/RP/REV/Cedulas_de_cuotas/Trash/2025/a.pdf");
        assert_eq!(llave_papelera("suelto.pdf"), "Trash/suelto.pdf");
        mover_a_papelera(&base, "CLIENTE/RP/REV/Cedulas_de_cuotas/a.pdf", "CLIENTE/RP/REV/Cedulas_de_cuotas/Trash/a.pdf")
            .await
            .unwrap();
        assert!(buscar_por_llave(&base, "CLIENTE/RP/REV/Cedulas_de_cuotas/a.pdf").await.unwrap().is_none());
        let o = buscar_por_llave(&base, "CLIENTE/RP/REV/Cedulas_de_cuotas/Trash/a.pdf").await.unwrap().unwrap();
        assert_eq!((o.estado.as_str(), o.sync_state.as_str()), ("TRASH", "PENDIENTE_TRASH"));
        assert!(llave_ignorada("CLIENTE/RP/REV/Cedulas_de_cuotas/Trash/a.pdf"));
        assert!(llave_ignorada("CLIENTE/RP/REV/Nominas/.keep"));
        assert!(!llave_ignorada("CLIENTE/RP/REV/Nominas/a.xml"));
        base.cerrar().await;
    }
}
