//! Suite de pruebas QA integrales y multiplataforma (Windows, Linux, macOS).
//!
//! Todas las pruebas son 100% autocontenidas: usan bases SQLite/SQLCipher temporales,
//! bóvedas locales temporales y `docu_local::remoto::AlmacenMemoria` como doble de RustFS.
//! No requieren red ni PostgreSQL externo.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{FixedOffset, NaiveDate, TimeZone, Utc};
use docu_local::boveda::{Boveda, CATEGORIA_CEDULAS, CATEGORIA_NOMINAS};
use docu_local::crypto::Llave;
use docu_local::fs_util::{
    eliminar_dir_seguro, normalizar_clave_remota, normalizar_nfc, normalizar_nombre_busqueda,
    unir_ruta_relativa,
};
use docu_local::remoto::{AlmacenMemoria, AlmacenObjetos};
use docu_local::sqlite::LlaveBase;
use docu_local::sync::{sincronizar_archivos, ResumenSync};
use docu_local::BaseLocal;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use uuid::Uuid;

use crate::cedulas::pdf_extractor::clean_text;
use crate::cedulas::regex_expressions::initialize_patterns;
use crate::cedulas::view_logic::delete_all_cedulas_for_revision;
use crate::db::ingesta::{
    clasificar_lote, marcar_archivo_activo, registrar_archivo_staged, ArchivoLote, EstadoArchivoLote,
};
use crate::db::local::{Client, DbPool};
use crate::db::{
    contar_nominas_de_registro_patronal, delete_nominas_de_registro_patronal,
    fetch_reporte_liquidaciones, save_nominas_to_db,
};
use crate::nominas::models::{ConceptoCfdiItem, DetalleNominaItem, Employee as NominaEmployee};
use crate::nominas::parser::parse_xml_file;
use crate::nominas::processor::DestinoNominas;
use crate::rustfs::{eliminar_objetos_rp_categoria_en, guardar_objeto};

// ============================================================================
// Infraestructura común de pruebas (BD cifrada + bóveda + RustFS en memoria)
// ============================================================================

struct EntornoQa {
    dir: TempDir,
    base: BaseLocal,
    pool: DbPool,
    boveda: Boveda,
    almacen: Arc<AlmacenMemoria>,
}

impl EntornoQa {
    fn nuevo() -> Self {
        let dir = tempfile::tempdir().expect("crear directorio temporal QA");
        let ruta_bd = dir.path().join("qa_local.db");
        let ruta_vault = dir.path().join("vault");
        let llave_bd = LlaveBase::new([0x42; 32]);
        let dek = Llave::desde_bytes([0x24; 32]);

        let base = docu_local::runtime::bloquear(async {
            let b = BaseLocal::abrir(&ruta_bd, &llave_bd, true)
                .await
                .expect("abrir BaseLocal temporal");
            let mut con = b.escritura.acquire().await.expect("adquirir conexión inicial");
            docu_local::esquema::aplicar_esquema(&mut con, &Uuid::now_v7())
                .await
                .expect("aplicar esquema SQLite");
            drop(con);
            b
        });

        let pool = DbPool::desde(base.escritura.clone(), 1);
        let boveda = Boveda::new(ruta_vault, &dek);
        let almacen = Arc::new(AlmacenMemoria::default());

        EntornoQa { dir, base, pool, boveda, almacen }
    }

    fn sync_archivos(&self) -> ResumenSync {
        let almacen_dyn: Arc<dyn AlmacenObjetos> = self.almacen.clone();
        docu_local::runtime::bloquear(async {
            let mut resumen = ResumenSync::default();
            sincronizar_archivos(&self.base, almacen_dyn, &self.boveda, &mut resumen)
                .await
                .expect("sincronizar_archivos");
            resumen
        })
    }

    fn cerrar(self) {
        let EntornoQa { dir, base, pool, .. } = self;
        // Cerrar primero los pools antes de soltar TempDir (obligatorio en Windows).
        drop(pool);
        docu_local::runtime::bloquear(async {
            base.cerrar().await;
        });
        drop(dir);
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn crear_entidades_base(
    c: &mut Client,
    nombre_cliente: &str,
    rp: &str,
    nombre_rev: &str,
) -> (Uuid, Uuid, Uuid, Uuid) {
    let id_cliente: Uuid = c
        .query_one(
            "INSERT INTO clientes (nombre, razon_social, rfc) VALUES ($1, $1, 'XAXX010101000') RETURNING id",
            &[&nombre_cliente],
        )
        .expect("insertar cliente")
        .get(0);

    let id_rp: Uuid = c
        .query_one(
            "INSERT INTO registros_patronales (id_cliente, registro) VALUES ($1, $2) RETURNING id",
            &[&id_cliente, &rp],
        )
        .expect("insertar registro patronal")
        .get(0);

    let id_rev: Uuid = c
        .query_one(
            "INSERT INTO revisiones (id_registro_patronal, nombre, folio) VALUES ($1, $2, 'FOL-QA-01') RETURNING id",
            &[&id_rp, &nombre_rev],
        )
        .expect("insertar revisión")
        .get(0);

    let id_emp: Uuid = c
        .query_one(
            "INSERT INTO empleados (id_cliente, nombre, nss, rfc, curp)
             VALUES ($1, 'JOSÉ PÉREZ LÓPEZ', '12345678901', 'PELJ800101ABC', 'PELJ800101HDFRRN01')
             RETURNING id",
            &[&id_cliente],
        )
        .expect("insertar empleado")
        .get(0);

    (id_cliente, id_rp, id_rev, id_emp)
}

fn contar_tabla(c: &mut Client, tabla: &str) -> i64 {
    let sql = format!("SELECT COUNT(*) FROM {tabla}");
    c.query_one(sql.as_str(), &[]).expect("contar tabla").get(0)
}

/// Extrae el bloque `{ ... }` completo a partir de la primera llave `{` en `texto[inicio..]`.
fn extraer_bloque_llaves(texto: &str, inicio: usize) -> &str {
    let bytes = texto.as_bytes();
    let mut i = inicio;
    while i < bytes.len() && bytes[i] != b'{' {
        i += 1;
    }
    assert!(i < bytes.len(), "No se encontró llave de apertura '{{'");
    let comienzo = i;
    let mut profundidad = 0usize;
    let mut en_cadena = false;
    let mut en_comentario_linea = false;
    let mut escape = false;

    while i < bytes.len() {
        let b = bytes[i];
        if en_comentario_linea {
            if b == b'\n' {
                en_comentario_linea = false;
            }
            i += 1;
            continue;
        }
        if en_cadena {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                en_cadena = false;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            en_comentario_linea = true;
            i += 2;
            continue;
        }
        if b == b'"' {
            en_cadena = true;
            i += 1;
            continue;
        }
        if b == b'{' {
            profundidad += 1;
        } else if b == b'}' {
            profundidad -= 1;
            if profundidad == 0 {
                return &texto[comienzo..=i];
            }
        }
        i += 1;
    }
    panic!("Bloque con llaves desbalanceadas en archivo Slint");
}

// ============================================================================
// QA 1: Reglas de UI en ui/revisiones_view.slint y ui/models.slint
// ============================================================================

#[test]
fn qa_1_vista_revision_reglas_ui() {
    let raiz = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let ruta_rev_view = raiz.join("ui").join("revisiones_view.slint");
    let ruta_models = raiz.join("ui").join("models.slint");

    let rev_src = fs::read_to_string(&ruta_rev_view)
        .unwrap_or_else(|e| panic!("No se pudo leer {}: {e}", ruta_rev_view.display()));
    let models_src = fs::read_to_string(&ruta_models)
        .unwrap_or_else(|e| panic!("No se pudo leer {}: {e}", ruta_models.display()));

    // 1. Verificar prohibición de "ID DB", "id_db_label" y "Ver Registros de Obras"
    assert!(
        !rev_src.contains("ID DB"),
        "ui/revisiones_view.slint NO debe contener 'ID DB'"
    );
    assert!(
        !models_src.contains("id_db_label"),
        "ui/models.slint NO debe contener 'id_db_label'"
    );
    assert!(
        !rev_src.contains("Ver Registros de Obras"),
        "ui/revisiones_view.slint NO debe contener 'Ver Registros de Obras'"
    );
    assert!(
        rev_src.contains("Ir a la Corrección"),
        "ui/revisiones_view.slint DEBE contener 'Ir a la Corrección'"
    );

    // 2. Extraer el bloque de la tarjeta de revisión (`for rev in AppData.revisiones_list : Rectangle { ... }`)
    let marcador_card = "for rev in AppData.revisiones_list : Rectangle";
    let pos_card = rev_src
        .find(marcador_card)
        .expect("Debe existir el bucle de tarjetas `for rev in AppData.revisiones_list : Rectangle`");
    let card_block = extraer_bloque_llaves(&rev_src, pos_card);

    // 3. "Periodo: " debe estar en el encabezado junto a `rev.nombre` y ANTES de "Concepto Diferencia:",
    //    y NO repetido al fondo de la tarjeta.
    let pos_nombre = card_block
        .find("rev.nombre")
        .expect("La tarjeta debe mostrar rev.nombre");
    let pos_periodo = card_block
        .find("\"Periodo: \"")
        .expect("La tarjeta debe mostrar el badge con \"Periodo: \"");
    let pos_concepto = card_block
        .find("Concepto Diferencia:")
        .expect("La tarjeta debe mostrar 'Concepto Diferencia:'");
    assert!(
        pos_nombre < pos_periodo && pos_periodo < pos_concepto,
        "\"Periodo: \" debe aparecer en el encabezado después de rev.nombre y antes de 'Concepto Diferencia:' \
         (pos_nombre={pos_nombre}, pos_periodo={pos_periodo}, pos_concepto={pos_concepto})"
    );
    assert_eq!(
        card_block.matches("Periodo: ").count(),
        1,
        "\"Periodo: \" debe aparecer únicamente una vez (en el encabezado) y no al final de la tarjeta"
    );

    // 4. Dentro de la tarjeta, TODOS los tokens hexadecimales rojos deben pertenecer exclusivamente
    //    a la columna "F. Máx Entrega Rev." / `rev.fecha_maxima_entrega_revision` / su subetiqueta.
    const ROJOS: [&str; 8] = [
        "#b91c1c", "#dc2626", "#ef4444", "#991b1b", "#fee2e2", "#fef2f2", "#fca5a5", "#fecaca",
    ];

    // Recolectar los rangos de los bloques `VerticalLayout { ... }` que pertenecen a "F. Máx Entrega Rev."
    let mut rangos_permitidos: Vec<(usize, usize)> = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel) = card_block[cursor..].find("VerticalLayout") {
        let inicio_vl = cursor + rel;
        let bloque_vl = extraer_bloque_llaves(card_block, inicio_vl);
        let fin_vl = (bloque_vl.as_ptr() as usize - card_block.as_ptr() as usize) + bloque_vl.len();
        if bloque_vl.contains("F. Máx Entrega Rev.")
            && bloque_vl.contains("rev.fecha_maxima_entrega_revision")
        {
            rangos_permitidos.push((inicio_vl, fin_vl));
        }
        cursor = inicio_vl + "VerticalLayout".len();
    }
    assert!(
        rangos_permitidos.len() >= 2,
        "Deben existir al menos 2 bloques VerticalLayout de 'F. Máx Entrega Rev.' (aprobada y no aprobada)"
    );

    let card_lower = card_block.to_lowercase();
    let mut total_rojos_validos = 0usize;
    for rojo in ROJOS {
        let mut busq = 0usize;
        while let Some(rel) = card_lower[busq..].find(rojo) {
            let pos = busq + rel;
            let permitido = rangos_permitidos
                .iter()
                .any(|&(ini, fin)| pos >= ini && pos < fin);
            assert!(
                permitido,
                "Color rojo '{rojo}' encontrado fuera de 'F. Máx Entrega Rev.' en la tarjeta de revisión (offset {pos}):\n{}",
                &card_block[pos.saturating_sub(80)..(pos + 80).min(card_block.len())]
            );
            total_rojos_validos += 1;
            busq = pos + rojo.len();
        }
    }
    assert!(
        total_rojos_validos >= 6,
        "Se esperaban textos en rojo dentro de 'F. Máx Entrega Rev.' (encontrados: {total_rojos_validos})"
    );

    // Verificación explícita de cero rojo en F. Máx Aprobación IMSS, pill RECHAZADA y botón eliminar.
    let pos_max_aprob = card_block
        .find("F. Máx Aprobación IMSS")
        .expect("Debe existir 'F. Máx Aprobación IMSS'");
    let vl_max_aprob_inicio = card_block[..pos_max_aprob]
        .rfind("VerticalLayout")
        .expect("VerticalLayout de F. Máx Aprobación IMSS");
    let bloque_max_aprob = extraer_bloque_llaves(card_block, vl_max_aprob_inicio).to_lowercase();
    for rojo in ROJOS {
        assert!(
            !bloque_max_aprob.contains(rojo),
            "'F. Máx Aprobación IMSS' NO debe usar color rojo ({rojo})"
        );
    }

    // Los pills viejos de estatus fueron reemplazados por Historial de fases y LineaFases (sin rojo).
    assert!(
        card_block.contains("Historial de fases"),
        "La tarjeta debe mostrar el botón 'Historial de fases'"
    );
    assert!(
        card_block.contains("LineaFases"),
        "La tarjeta debe mostrar los componentes LineaFases"
    );
    let ruta_fases_ui = raiz.join("ui").join("fases_revision.slint");
    let fases_src = fs::read_to_string(&ruta_fases_ui)
        .unwrap_or_else(|e| panic!("No se pudo leer {}: {e}", ruta_fases_ui.display()));
    let pos_linea = fases_src
        .find("export component LineaFases")
        .expect("Debe existir el componente LineaFases en ui/fases_revision.slint");
    let bloque_linea = extraer_bloque_llaves(&fases_src, pos_linea).to_lowercase();
    for rojo in ROJOS {
        assert!(
            !bloque_linea.contains(rojo),
            "El componente LineaFases NO debe usar color rojo ({rojo})"
        );
    }

    let pos_del_btn = card_block
        .find("btn_del_rev")
        .expect("Debe existir botón eliminar btn_del_rev");
    let rect_del_inicio = card_block[..pos_del_btn]
        .rfind("Rectangle")
        .expect("Rectangle del botón eliminar");
    let bloque_del = extraer_bloque_llaves(card_block, rect_del_inicio).to_lowercase();
    for rojo in ROJOS {
        assert!(
            !bloque_del.contains(rojo),
            "El botón eliminar de la tarjeta NO debe usar color rojo ({rojo})"
        );
    }
}

// ============================================================================
// QA 2: Cero referencias remanentes a "Reparar desde RustFS"
// ============================================================================

fn recorrer_archivos(dir: &Path, salida: &mut Vec<PathBuf>) {
    let Ok(entradas) = fs::read_dir(dir) else {
        return;
    };
    for entrada in entradas.flatten() {
        let ruta = entrada.path();
        if ruta.is_dir() {
            let nombre = ruta.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if nombre == "target" || nombre == ".git" {
                continue;
            }
            recorrer_archivos(&ruta, salida);
        } else if ruta.is_file() {
            salida.push(ruta);
        }
    }
}

#[test]
fn qa_2_cero_referencias_reparar_desde_rustfs() {
    const PROHIBIDOS: [&str; 5] = [
        "Reparar desde RustFS",
        "reparar_rustfs",
        "HERRAMIENTA_REPARACION",
        "reconcile_all_liquidaciones_vinculaciones_from_rustfs",
        "clean_and_repair_detalles_liquidaciones_database",
    ];

    let raiz = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut archivos = Vec::new();
    for carpeta in ["ui", "src", "crates"] {
        recorrer_archivos(&raiz.join(carpeta), &mut archivos);
    }

    let mut inspeccionados = 0usize;
    let mut hallazgos: Vec<String> = Vec::new();

    for ruta in archivos {
        if ruta
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "pruebas_multiplataforma_qa.rs")
        {
            continue;
        }
        let Ok(contenido) = fs::read_to_string(&ruta) else {
            continue;
        };
        inspeccionados += 1;
        for patron in PROHIBIDOS {
            if contenido.contains(patron) {
                hallazgos.push(format!("{}: contiene '{patron}'", ruta.display()));
            }
        }
    }

    assert!(
        inspeccionados >= 50,
        "Se esperaban al menos 50 archivos inspeccionados en ui/, src/, crates/ (fueron {inspeccionados})"
    );
    assert!(
        hallazgos.is_empty(),
        "Se encontraron referencias prohibidas a la herramienta eliminada:\n{}",
        hallazgos.join("\n")
    );
}

// ============================================================================
// QA 3: Ciclo borrar y re-subir cédulas en los 4 almacenes + Unicode NFC/NFD
// ============================================================================

#[test]
fn qa_3_ciclo_borrar_y_resubir_cedulas_4_almacenes_y_unicode() {
    let env = EntornoQa::nuevo();
    let pdf_bytes = b"%PDF-1.4\n1 0 obj <<>> endobj\n% Cedula Marzo 2025 QA\n%%EOF\n";
    let sha_pdf = sha256_hex(pdf_bytes);

    // Clave con separadores Windows `\` y nombre en forma Unicode NFD (`e` + acento combinante).
    let clave_windows_nfd =
        "Cliente\\RP1\\Revisión\\Cedulas_de_cuotas\\2025\\MARZO\\Ce\u{0301}dula_Marzo.pdf";
    let clave_esperada_nfc =
        "Cliente/RP1/Revisión/Cedulas_de_cuotas/2025/MARZO/Cédula_Marzo.pdf";

    let (id_rp, id_rev, vault_id, ruta_enc): (Uuid, Uuid, Uuid, PathBuf) = {
        let mut c = env.pool.get().expect("obtener cliente SQLite");
        let (_id_cliente, id_rp, id_rev, id_emp) =
            crear_entidades_base(&mut c, "Cliente", "RP1", "Revisión");

        // Obra en marzo 2025
        c.execute(
            "INSERT INTO registros_obras (id_revision, id_registro_patronal, numero, fecha_inicio, fecha_fin, creado_usuario)
             VALUES ($1, $2, 'OBRA-QA-01', '2025-03-01', '2025-03-31', 1)",
            &[&id_rev, &id_rp],
        )
        .expect("insertar obra");

        // Registrar archivo en archivos_cedulas en estado ACTIVO con el SHA-256 del PDF
        let lote_inicial = ArchivoLote {
            nombre_original: "Ce\u{0301}dula_Marzo.pdf".to_string(),
            sha256: sha_pdf.clone(),
            tipo: "SUA".to_string(),
            anio: 2025,
            mes: 3,
            trabajadores: 1,
            paginas: Some(1),
        };
        let id_archivo = registrar_archivo_staged(
            &mut c,
            id_rp,
            Some(id_rev),
            &lote_inicial,
            clave_windows_nfd,
            ".staging_qa/Ce\u{0301}dula_Marzo.pdf",
        )
        .expect("registrar_archivo_staged");
        marcar_archivo_activo(&mut c, id_archivo).expect("marcar_archivo_activo");

        // Insertar liquidacion + detalle + reporte_liquidacion
        let id_liq: Uuid = c
            .query_one(
                "INSERT INTO liquidaciones
                    (id_registro_patronal, id_empleado, mes_periodo, mes_periodo_int, anio_periodo, nombre_archivo, id_archivo)
                 VALUES ($1, $2, 'MARZO', 3, 2025, 'Cédula_Marzo.pdf', $3)
                 RETURNING id",
                &[&id_rp, &id_emp, &id_archivo],
            )
            .expect("insertar liquidación")
            .get(0);

        c.execute(
            "INSERT INTO detalles_liquidaciones
                (id_liquidacion, clave, fecha, dias, sdi, cf, patronal, obrera, subtotal)
             VALUES ($1, 'ALTA', '2025-03-01', 31, 500.0, 120.0, 450.0, 90.0, 540.0)",
            &[&id_liq],
        )
        .expect("insertar detalle_liquidacion");

        c.execute(
            "INSERT INTO reportes_liquidaciones
                (id_liquidacion, id_empleado, mes_periodo, mes_periodo_int, anio_periodo,
                 nombre_archivo, id_registro_patronal, id_revision, estado)
             VALUES ($1, $2, 'MARZO', 3, 2025, 'Cédula_Marzo.pdf', $3, $4, 'ACTIVO')",
            &[&id_liq, &id_emp, &id_rp, &id_rev],
        )
        .expect("insertar reporte_liquidacion");

        // Guardar en bóveda local cifrada usando ruta Windows + NFD
        let guardado = guardar_objeto(
            &mut c,
            &env.boveda,
            clave_windows_nfd,
            CATEGORIA_CEDULAS,
            "ACTIVO",
            &pdf_bytes[..],
        )
        .expect("guardar_objeto en bóveda");

        let ruta_enc = env.boveda.ruta_objeto(&guardado.id);
        assert!(ruta_enc.exists(), "El archivo .enc local debe existir tras guardar_objeto");

        (id_rp, id_rev, guardado.id, ruta_enc)
    };

    // Sincronizar subida inicial a RustFS mock (`AlmacenMemoria`)
    let res_subida = env.sync_archivos();
    assert_eq!(res_subida.archivos_subidos, 1, "Debe subirse 1 cédula al almacén remoto");
    assert_eq!(res_subida.archivos_con_error, 0);
    let claves_remotas = env.almacen.listar().expect("listar AlmacenMemoria");
    assert_eq!(
        claves_remotas,
        vec![clave_esperada_nfc.to_string()],
        "RustFS debe almacenar la clave normalizada con `/` y Unicode NFC"
    );

    // Antes de borrar, clasificar_lote debe detectar el mismo SHA-256 como IdenticoYaCargado
    {
        let mut c = env.pool.get().expect("cliente clasificación previa");
        let lote_check = vec![ArchivoLote {
            nombre_original: "Cédula_Marzo.pdf".to_string(),
            sha256: sha_pdf.clone(),
            tipo: "SUA".to_string(),
            anio: 2025,
            mes: 3,
            trabajadores: 1,
            paginas: Some(1),
        }];
        let estados = clasificar_lote(&mut c, id_rp, &lote_check).expect("clasificar_lote previo");
        assert!(
            matches!(estados.as_slice(), [EstadoArchivoLote::IdenticoYaCargado { .. }]),
            "Antes de borrar, clasificar_lote debe retornar IdenticoYaCargado; obtuvo {estados:?}"
        );
    }

    // Simular carpeta temporal de caché de extracción para validar `eliminar_dir_seguro`
    let cache_dir = env.dir.path().join("cache_cedulas_qa");
    fs::create_dir_all(&cache_dir).expect("crear cache_dir");
    fs::write(cache_dir.join("tmp_cedula.pdf"), pdf_bytes).expect("escribir archivo temporal");

    // Ejecutar borrado completo de cédulas (BD + Bóveda + caché temporal)
    {
        let mut c = env.pool.get().expect("cliente borrado cédulas");
        let borradas_bd =
            delete_all_cedulas_for_revision(&mut c, &id_rev.to_string()).expect("delete_all_cedulas_for_revision");
        assert_eq!(borradas_bd, 1, "Debe eliminarse 1 liquidación");

        let borradas_boveda =
            eliminar_objetos_rp_categoria_en(&mut c, &env.boveda, "Cliente", "RP1", "Cedulas_de_cuotas")
                .expect("eliminar_objetos_rp_categoria_en");
        assert_eq!(borradas_boveda, 1, "Debe marcarse/eliminarse 1 objeto en bóveda");

        eliminar_dir_seguro(&cache_dir).expect("eliminar_dir_seguro");

        // 1. Verificar tablas vacías en SQLite
        assert_eq!(contar_tabla(&mut c, "liquidaciones"), 0);
        assert_eq!(contar_tabla(&mut c, "detalles_liquidaciones"), 0);
        assert_eq!(contar_tabla(&mut c, "reportes_liquidaciones"), 0);
        assert_eq!(contar_tabla(&mut c, "archivos_cedulas"), 0);

        // 2. Verificar que sync_salida tiene operaciones DELETE encoladas hacia PostgreSQL
        let deletes_liq: i64 = c
            .query_one(
                "SELECT COUNT(*) FROM sync_salida WHERE tabla = 'liquidaciones' AND op = 'DELETE'",
                &[],
            )
            .unwrap()
            .get(0);
        let deletes_arch: i64 = c
            .query_one(
                "SELECT COUNT(*) FROM sync_salida WHERE tabla = 'archivos_cedulas' AND op = 'DELETE'",
                &[],
            )
            .unwrap()
            .get(0);
        let deletes_rep: i64 = c
            .query_one(
                "SELECT COUNT(*) FROM sync_salida WHERE tabla = 'reportes_liquidaciones' AND op = 'DELETE'",
                &[],
            )
            .unwrap()
            .get(0);
        assert!(deletes_liq >= 1, "sync_salida debe encolar DELETE de liquidaciones");
        assert!(deletes_arch >= 1, "sync_salida debe encolar DELETE de archivos_cedulas");
        assert!(deletes_rep >= 1, "sync_salida debe encolar DELETE de reportes_liquidaciones");
    }

    // 3. El .enc local y la caché temporal ya no existen en disco
    assert!(
        !ruta_enc.exists() && !env.boveda.existe(&vault_id),
        "El archivo cifrado .enc local debe haberse eliminado físicamente del disco"
    );
    assert!(!cache_dir.exists(), "La carpeta temporal de caché debe haberse eliminado");

    // 4. Sincronizar borrado con RustFS mock y verificar que un 2º sync NO lo resucita
    let res_borrado = env.sync_archivos();
    assert_eq!(res_borrado.archivos_retirados, 1, "Debe retirar 1 archivo remoto en RustFS");
    assert_eq!(res_borrado.archivos_con_error, 0);
    assert!(
        env.almacen.listar().expect("listar tras borrado").is_empty(),
        "AlmacenMemoria (RustFS) debe quedar vacío tras sincronizar borrado"
    );
    {
        let mut c = env.pool.get().expect("verificar vault_objects vacío");
        assert_eq!(
            contar_tabla(&mut c, "vault_objects"),
            0,
            "La fila de vault_objects debe eliminarse tras completar PENDIENTE_BORRADO"
        );
    }

    let res_segundo_sync = env.sync_archivos();
    assert_eq!(res_segundo_sync.archivos_bajados, 0, "Un 2º sync NO debe resucitar el archivo");
    assert!(
        env.almacen.listar().expect("listar 2º sync").is_empty(),
        "RustFS debe seguir vacío tras el 2º sync"
    );
    {
        let mut c = env.pool.get().expect("verificar vault_objects tras 2º sync");
        assert_eq!(contar_tabla(&mut c, "vault_objects"), 0);
    }

    // 5. Re-subir los MISMOS bytes PDF (con NFC y con MAYÚSCULAS): debe ser Nuevo (NO duplicado)
    {
        let mut c = env.pool.get().expect("cliente re-subida cédula");
        for nombre_resubida in ["Cédula_Marzo.pdf", "CÉDULA_MARZO.PDF"] {
            let lote = vec![ArchivoLote {
                nombre_original: nombre_resubida.to_string(),
                sha256: sha_pdf.clone(),
                tipo: "SUA".to_string(),
                anio: 2025,
                mes: 3,
                trabajadores: 1,
                paginas: Some(1),
            }];
            let estados = clasificar_lote(&mut c, id_rp, &lote).expect("clasificar_lote re-subida");
            assert_eq!(
                estados,
                vec![EstadoArchivoLote::Nuevo],
                "Tras borrar, '{nombre_resubida}' con mismo SHA-256 debe clasificarse como Nuevo"
            );
        }

        let clave_resubida = "Cliente/RP1/Revisión/Cedulas_de_cuotas/2025/MARZO/Cédula_Marzo.pdf";
        let g2 = guardar_objeto(
            &mut c,
            &env.boveda,
            clave_resubida,
            CATEGORIA_CEDULAS,
            "ACTIVO",
            &pdf_bytes[..],
        )
        .expect("re-guardar objeto en bóveda");
        assert!(env.boveda.existe(&g2.id), "Nuevo .enc debe existir tras re-subida");

        let lote_nuevo = ArchivoLote {
            nombre_original: "Cédula_Marzo.pdf".to_string(),
            sha256: sha_pdf,
            tipo: "SUA".to_string(),
            anio: 2025,
            mes: 3,
            trabajadores: 1,
            paginas: Some(1),
        };
        let id_arch_nuevo = registrar_archivo_staged(
            &mut c,
            id_rp,
            Some(id_rev),
            &lote_nuevo,
            clave_resubida,
            ".staging_qa2/Cédula_Marzo.pdf",
        )
        .expect("re-registrar archivos_cedulas");
        marcar_archivo_activo(&mut c, id_arch_nuevo).expect("re-activar archivo");
        assert_eq!(contar_tabla(&mut c, "archivos_cedulas"), 1);
    }

    env.cerrar();
}

// ============================================================================
// QA 4: Ciclo borrar y re-subir nóminas (RP + Revisión) en los 4 almacenes
// ============================================================================

fn construir_nomina_prueba(timbre_uuid: Uuid, nombre_archivo: &str) -> NominaEmployee {
    let mut emp = NominaEmployee {
        nombrearchivo: nombre_archivo.to_string(),
        nombre: Some("JOSÉ PÉREZ LÓPEZ".to_string()),
        numseguridadsocial: Some("12345678901".to_string()),
        rfc_receptor: Some("PELJ800101ABC".to_string()),
        curp_receptor: Some("PELJ800101HDFRRN01".to_string()),
        rfc_emisor: Some("XAXX010101000".to_string()),
        nombre_emisor: Some("CLIENTE".to_string()),
        registro_patronal: Some("RP1".to_string()),
        uuid: Some(timbre_uuid.to_string().to_uppercase()),
        total: Some(7500.0),
        fechainiciorellaboral: NaiveDate::from_ymd_opt(2024, 1, 15),
        salariobasecotapor: Some(500.0),
        salariodiariointegrado: Some(525.0),
        ..Default::default()
    };
    emp.timbre.uuid = emp.uuid.clone();
    emp.nomina.version_nomina = Some("1.2".to_string());
    emp.nomina.tipo_nomina = Some("O".to_string());
    emp.nomina.fechapago = NaiveDate::from_ymd_opt(2025, 3, 15);
    emp.nomina.fechainicialpago = NaiveDate::from_ymd_opt(2025, 3, 1);
    emp.nomina.fechafinalpago = NaiveDate::from_ymd_opt(2025, 3, 15);
    emp.nomina.numdiaspagados = Some(15.0);
    emp.nomina.total_sueldos = Some(7500.0);
    emp.nomina.total_gravado = Some(7500.0);
    emp.nomina.total_exento = Some(0.0);
    emp.nomina.periodicidad_pago = Some("04".to_string());
    emp.contrato.tipo_contrato = Some("01".to_string());
    emp.contrato.puesto = Some("OPERADOR".to_string());
    emp.detalles_nomina.push(DetalleNominaItem {
        tipo_concepto_categoria: "PERCEPCIONES".to_string(),
        tipo_sat: "001".to_string(),
        clave: "001".to_string(),
        concepto: "SUELDO QUINCENAL".to_string(),
        importe_gravado: Some(7500.0),
        importe_exento: Some(0.0),
        importe: 7500.0,
    });
    emp.cfdi.conceptos.push(ConceptoCfdiItem {
        clave_prod_serv: Some("84111505".to_string()),
        clave_unidad: Some("ACT".to_string()),
        descripcion: Some("Pago de nómina".to_string()),
        cantidad: Some(1),
        valor_unitario: Some(7500.0),
        importe: Some(7500.0),
        descuento: None,
        objeto_imp: Some("01".to_string()),
    });
    emp
}

#[test]
fn qa_4_ciclo_borrar_y_resubir_nominas_rp_y_revision_4_almacenes() {
    let env = EntornoQa::nuevo();
    let uuid_1 = Uuid::now_v7();
    let uuid_2 = Uuid::now_v7();
    let nom_1 = construir_nomina_prueba(uuid_1, "nómina_1.xml");
    let nom_2 = construir_nomina_prueba(uuid_2, "NÓMINA_2.XML");

    let clave_1_nfd = "Cliente/RP1/Rev1/Nominas/no\u{0301}mina_1.xml";
    let clave_2_upper = "Cliente/RP1/GENERAL/Nominas/NÓMINA_2.XML";
    let clave_1_esperada = "Cliente/RP1/Rev1/Nominas/nómina_1.xml";

    let (id_rp, id_rev, enc_1, enc_2): (Uuid, Uuid, PathBuf, PathBuf) = {
        let mut c = env.pool.get().expect("cliente inicial nóminas");
        let (_id_cliente, id_rp, id_rev, _id_emp) =
            crear_entidades_base(&mut c, "Cliente", "RP1", "Rev1");

        // Obra para generar también un reporte de nómina vinculado
        c.execute(
            "INSERT INTO registros_obras (id_revision, id_registro_patronal, numero, fecha_inicio, fecha_fin, creado_usuario)
             VALUES ($1, $2, 'OBRA-NOM-01', '2025-03-01', '2025-03-31', 1)",
            &[&id_rev, &id_rp],
        )
        .expect("insertar obra");

        // 1. Insertar nómina 1 a nivel Revisión (`id_revision = Some(id_rev)`)
        let st1 = save_nominas_to_db(
            &mut c,
            std::slice::from_ref(&nom_1),
            DestinoNominas {
                id_registro_patronal: Some(id_rp),
                id_revision: Some(id_rev),
            },
        )
        .expect("guardar nómina 1");
        assert_eq!(st1.nominas_guardadas, 1, "errores: {:?}", st1.errores);
        assert_eq!(st1.nominas_ya_registradas, 0);

        // 2. Insertar nómina 2 a nivel RP (`id_revision = None`)
        let st2 = save_nominas_to_db(
            &mut c,
            std::slice::from_ref(&nom_2),
            DestinoNominas {
                id_registro_patronal: Some(id_rp),
                id_revision: None,
            },
        )
        .expect("guardar nómina 2");
        assert_eq!(st2.nominas_guardadas, 1, "errores: {:?}", st2.errores);
        assert_eq!(st2.nominas_ya_registradas, 0);

        // Poblar reportes_nominas para comprobar que también se limpian
        {
            let mut tx = c.transaction().expect("tx sync reportes nóminas");
            crate::db::nominas_reporte::sync_reportes_nominas_revision_tx(&mut tx, id_rev)
                .expect("sync_reportes_nominas_revision_tx");
            tx.commit().expect("commit sync reportes nóminas");
        }
        assert!(
            contar_tabla(&mut c, "reportes_nominas") >= 1,
            "Debe haberse creado al menos 1 fila en reportes_nominas"
        );

        // Guardar objetos en bóveda bajo `<Rev>` (NFD) y `GENERAL` (mayúsculas/NFC)
        let g1 = guardar_objeto(
            &mut c,
            &env.boveda,
            clave_1_nfd,
            CATEGORIA_NOMINAS,
            "ACTIVO",
            b"<xml>nomina_1</xml>" as &[u8],
        )
        .expect("guardar bóveda nómina 1");
        let g2 = guardar_objeto(
            &mut c,
            &env.boveda,
            clave_2_upper,
            CATEGORIA_NOMINAS,
            "ACTIVO",
            b"<xml>nomina_2</xml>" as &[u8],
        )
        .expect("guardar bóveda nómina 2");

        let enc_1 = env.boveda.ruta_objeto(&g1.id);
        let enc_2 = env.boveda.ruta_objeto(&g2.id);
        assert!(enc_1.exists() && enc_2.exists(), "Ambos .enc locales deben existir");

        // Conteo debe incluir ambas nóminas (revisión + RP)
        let conteo = contar_nominas_de_registro_patronal(&mut c, id_rp)
            .expect("contar_nominas_de_registro_patronal");
        assert_eq!(conteo.nominas, 2, "Debe contar tanto la nómina de revisión como la de RP");

        // Re-insertar el mismo timbre_uuid debe reportar ya_existe == true (`nominas_ya_registradas == 1`)
        let dup = save_nominas_to_db(
            &mut c,
            std::slice::from_ref(&nom_1),
            DestinoNominas {
                id_registro_patronal: Some(id_rp),
                id_revision: Some(id_rev),
            },
        )
        .expect("re-intentar nómina duplicada");
        assert_eq!(dup.nominas_guardadas, 0);
        assert_eq!(
            dup.nominas_ya_registradas, 1,
            "Antes de borrar, re-insertar el mismo timbre_uuid debe reportar ya_existe"
        );

        (id_rp, id_rev, enc_1, enc_2)
    };

    // Sincronizar ambas nóminas al almacén remoto mock
    let res_up = env.sync_archivos();
    assert_eq!(res_up.archivos_subidos, 2);
    assert_eq!(res_up.archivos_con_error, 0);
    let mut remotos = env.almacen.listar().expect("listar remotos nóminas");
    remotos.sort();
    let mut esperados = vec![clave_1_esperada.to_string(), clave_2_upper.to_string()];
    esperados.sort();
    assert_eq!(remotos, esperados, "RustFS mock debe contener ambas llaves normalizadas en NFC");

    // Ejecutar borrado de nóminas del RP + limpieza de bóveda en categoría "Nominas"
    {
        let mut c = env.pool.get().expect("cliente borrado nóminas");
        let res_del = delete_nominas_de_registro_patronal(&mut c, id_rp)
            .expect("delete_nominas_de_registro_patronal");
        assert_eq!(res_del.nominas, 2, "Deben eliminarse las 2 nóminas");

        let del_vault = eliminar_objetos_rp_categoria_en(&mut c, &env.boveda, "Cliente", "RP1", "Nominas")
            .expect("eliminar_objetos_rp_categoria_en Nominas");
        assert_eq!(del_vault, 2, "Deben eliminarse ambos objetos (Rev1 y GENERAL)");

        // 1. Verificar todas las tablas en 0
        assert_eq!(contar_tabla(&mut c, "nominas"), 0);
        assert_eq!(contar_tabla(&mut c, "detalles_nominas"), 0);
        assert_eq!(contar_tabla(&mut c, "reportes_nominas"), 0);
        assert_eq!(contar_tabla(&mut c, "cfdis"), 0);
        assert_eq!(contar_tabla(&mut c, "contratos"), 0);

        // 2. Verificar DELETE encolados en sync_salida hacia PostgreSQL
        let del_nom: i64 = c
            .query_one(
                "SELECT COUNT(*) FROM sync_salida WHERE tabla = 'nominas' AND op = 'DELETE'",
                &[],
            )
            .unwrap()
            .get(0);
        let del_cfdi: i64 = c
            .query_one(
                "SELECT COUNT(*) FROM sync_salida WHERE tabla = 'cfdis' AND op = 'DELETE'",
                &[],
            )
            .unwrap()
            .get(0);
        assert!(del_nom >= 2, "sync_salida debe contener DELETE de ambas nóminas");
        assert!(del_cfdi >= 2, "sync_salida debe contener DELETE de ambos CFDIs");
    }

    // 3. Ambos .enc locales (Rev1 y GENERAL) físicamente borrados del disco
    assert!(!enc_1.exists(), "El .enc de Rev1 debe haberse borrado del disco");
    assert!(!enc_2.exists(), "El .enc de GENERAL debe haberse borrado del disco");

    // 4. sincronizar_archivos borra ambas llaves de RustFS mock y un 2º sync NO las resucita
    let res_del_sync = env.sync_archivos();
    assert_eq!(res_del_sync.archivos_retirados, 2);
    assert_eq!(res_del_sync.archivos_con_error, 0);
    assert!(
        env.almacen.listar().expect("listar tras borrado nóminas").is_empty(),
        "AlmacenMemoria debe quedar vacío tras borrar ambas nóminas"
    );
    let res_resurrect = env.sync_archivos();
    assert_eq!(res_resurrect.archivos_bajados, 0);
    assert!(env.almacen.listar().unwrap().is_empty());
    {
        let mut c = env.pool.get().expect("verificar vault_objects tras borrado nóminas");
        assert_eq!(contar_tabla(&mut c, "vault_objects"), 0);
    }

    // 5. Re-insertar el EXACTAMENTE mismo timbre_uuid debe triunfar (`ya_existe == false`, count = 1)
    {
        let mut c = env.pool.get().expect("cliente re-inserción nómina");
        let re = save_nominas_to_db(
            &mut c,
            std::slice::from_ref(&nom_1),
            DestinoNominas {
                id_registro_patronal: Some(id_rp),
                id_revision: Some(id_rev),
            },
        )
        .expect("re-insertar nómina tras borrado");
        assert_eq!(re.nominas_ya_registradas, 0, "No debe detectarse como duplicada");
        assert_eq!(re.nominas_guardadas, 1, "Debe insertarse limpiamente; errores: {:?}", re.errores);
        assert_eq!(contar_tabla(&mut c, "nominas"), 1);
    }

    env.cerrar();
}

// ============================================================================
// QA 5: Paridad multiplataforma Windows / Linux / macOS + Auto-sync Reporte
// ============================================================================

fn encode_windows_1252(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| match c {
            'Á' => 0xC1,
            'É' => 0xC9,
            'Í' => 0xCD,
            'Ó' => 0xD3,
            'Ú' => 0xDA,
            'Ñ' => 0xD1,
            'á' => 0xE1,
            'é' => 0xE9,
            'í' => 0xED,
            'ó' => 0xF3,
            'ú' => 0xFA,
            'ñ' => 0xF1,
            other if (other as u32) < 0x80 => other as u8,
            _ => b'?',
        })
        .collect()
}

fn es_encabezado_sua_multiplataforma(raw_text: &str) -> bool {
    let text_lower = normalizar_nfc(raw_text).to_lowercase();
    let text_ascii: String = raw_text
        .chars()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c) && *c != '\u{feff}')
        .map(|c| match c {
            'á' | 'à' | 'ä' | 'â' | 'Á' | 'À' | 'Ä' | 'Â' => 'a',
            'é' | 'è' | 'ë' | 'ê' | 'É' | 'È' | 'Ë' | 'Ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' | 'Í' | 'Ì' | 'Ï' | 'Î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'Ó' | 'Ò' | 'Ö' | 'Ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' | 'Ú' | 'Ù' | 'Ü' | 'Û' => 'u',
            'ñ' | 'Ñ' => 'n',
            other => other.to_ascii_lowercase(),
        })
        .collect();
    !crate::cedulas::ema::is_bimestral_document(raw_text)
        && (text_lower.contains("cédula de determinación de cuotas")
            || text_ascii.contains("cedula de determinacion de cuotas")
            || text_lower.contains("sistema único de autodeterminación")
            || text_ascii.contains("sistema unico de autodeterminacion")
            || (text_ascii.contains("registro patronal") && text_ascii.contains("delegacion imss")))
}

#[test]
fn qa_5_multiplataforma_win_linux_macos_reportes_y_fs() {
    // ------------------------------------------------------------------------
    // 5.1 Normalización de rutas y claves (Windows vs Linux vs macOS NFD)
    // ------------------------------------------------------------------------
    let win_path = r"C:\Users\José\Nóminas\file.xml";
    let linux_path = "/home/jose/Nóminas/file.xml";
    let macos_nfd_path = "/Users/jose/No\u{0301}minas/file.xml";

    assert_eq!(
        normalizar_clave_remota("Cliente\\RP1\\Rev\\No\u{0301}minas\\file.xml"),
        "Cliente/RP1/Rev/Nóminas/file.xml"
    );
    assert_eq!(
        normalizar_clave_remota("/Cliente//RP1/Rev/Nóminas/file.xml/"),
        "Cliente/RP1/Rev/Nóminas/file.xml"
    );

    let base = PathBuf::from("base_sandbox");
    let joined_win = unir_ruta_relativa(&base, win_path);
    let joined_linux = unir_ruta_relativa(&base, linux_path);
    let joined_mac = unir_ruta_relativa(&base, macos_nfd_path);
    // Todos deben terminar exactamente en `Nóminas/file.xml` en forma NFC (sin letra de unidad `C:`)
    assert_eq!(
        joined_win,
        base.join("Users").join("José").join("Nóminas").join("file.xml")
    );
    assert_eq!(
        joined_linux,
        base.join("home").join("jose").join("Nóminas").join("file.xml")
    );
    assert_eq!(
        joined_mac,
        base.join("Users").join("jose").join("Nóminas").join("file.xml")
    );

    // Path traversal rechazado (`..` omitido, resultado contenido dentro de `base`)
    let traversal = unir_ruta_relativa(&base, "../../etc\\..\\passwd");
    assert!(traversal.starts_with(&base));
    assert_eq!(traversal, base.join("etc").join("passwd"));

    // Búsqueda insensible a mayúsculas y forma Unicode NFC vs NFD
    assert_eq!(
        normalizar_nombre_busqueda("No\u{0301}minas"),
        normalizar_nombre_busqueda("NÓMINAS")
    );
    assert_eq!(
        normalizar_nombre_busqueda("  Ce\u{0301}dula_Marzo.PDF "),
        normalizar_nombre_busqueda("cédula_marzo.pdf")
    );

    // ------------------------------------------------------------------------
    // 5.2 Paridad de parseo XML CFDI Nómina (Linux / Win BOM+CFDI: / Win-1252 / macOS NFD)
    // ------------------------------------------------------------------------
    let uuid_fijo = "12345678-1234-4123-8123-1234567890AB";
    let xml_plantilla = |prefix_cfdi: &str, nombre_emp: &str, eol: &str| -> String {
        let xmlns_decl = if prefix_cfdi == "cfdi" {
            r#"xmlns:cfdi="http://www.sat.gob.mx/cfd/4" xmlns:nomina12="http://www.sat.gob.mx/nomina12" xmlns:tfd="http://www.sat.gob.mx/TimbreFiscalDigital""#
        } else {
            // Prefijo CFDI en mayúsculas sin declarar xmlns:CFDI -> ejercita `strip_known_tag_prefixes`
            r#"xmlns:nomina12="http://www.sat.gob.mx/nomina12" xmlns:tfd="http://www.sat.gob.mx/TimbreFiscalDigital""#
        };
        let raw = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<{p}:Comprobante {xmlns} Version="4.0" Fecha="2025-03-15T12:00:00" Total="7500.00" SubTotal="7500.00" Moneda="MXN" TipoDeComprobante="N">
  <{p}:Emisor Rfc="XAXX010101000" Nombre="CONSTRUCTORA MÉXICO SA" RegimenFiscal="601"/>
  <{p}:Receptor Rfc="PELJ800101ABC" Nombre="{emp}" DomicilioFiscalReceptor="06600" RegimenFiscalReceptor="605" UsoCFDI="CN01"/>
  <{p}:Conceptos>
    <{p}:Concepto ClaveProdServ="84111505" Cantidad="1" ClaveUnidad="ACT" Descripcion="Pago de nómina" ValorUnitario="7500.00" Importe="7500.00" ObjetoImp="01"/>
  </{p}:Conceptos>
  <{p}:Complemento>
    <nomina12:Nomina Version="1.2" TipoNomina="O" FechaPago="2025-03-15" FechaInicialPago="2025-03-01" FechaFinalPago="2025-03-15" NumDiasPagados="15" TotalPercepciones="7500.00">
      <nomina12:Emisor RegistroPatronal="Y5512345101"/>
      <nomina12:Receptor Curp="PELJ800101HDFRRN01" NumSeguridadSocial="12345678901" FechaInicioRelLaboral="2024-01-15" TipoContrato="01" TipoJornada="01" TipoRegimen="02" NumEmpleado="101" PeriodicidadPago="04" SalarioBaseCotApor="500.00" SalarioDiarioIntegrado="525.00" ClaveEntFed="CMX"/>
      <nomina12:Percepciones TotalSueldos="7500.00" TotalGravado="7500.00" TotalExento="0.00">
        <nomina12:Percepcion TipoPercepcion="001" Clave="001" Concepto="Sueldo Quincenal" ImporteGravado="7500.00" ImporteExento="0.00"/>
      </nomina12:Percepciones>
    </nomina12:Nomina>
    <tfd:TimbreFiscalDigital Version="1.1" UUID="{uuid}" FechaTimbrado="2025-03-15T12:05:00" RfcProvCertif="SAT970701NN3" NoCertificadoSAT="00001000000500000001"/>
  </{p}:Complemento>
</{p}:Comprobante>"#,
            p = prefix_cfdi,
            xmlns = xmlns_decl,
            emp = nombre_emp,
            uuid = uuid_fijo
        );
        raw.replace('\n', eol)
    };

    let tmp_xml = tempfile::tempdir().expect("tempdir xml");
    // (a) Linux UTF-8 + LF
    let f_linux = tmp_xml.path().join("linux_utf8_lf.xml");
    fs::write(&f_linux, xml_plantilla("cfdi", "JOSÉ PÉREZ NÚÑEZ", "\n").as_bytes()).unwrap();

    // (b) Windows UTF-8 BOM + CRLF + prefijo uppercase `CFDI:`
    let f_win_bom = tmp_xml.path().join("windows_bom_crlf_upper.xml");
    let mut win_bom_bytes = vec![0xEF, 0xBB, 0xBF];
    win_bom_bytes.extend_from_slice(xml_plantilla("CFDI", "JOSÉ PÉREZ NÚÑEZ", "\r\n").as_bytes());
    fs::write(&f_win_bom, &win_bom_bytes).unwrap();

    // (c) Windows-1252 / Latin-1 + CRLF
    let f_win_1252 = tmp_xml.path().join("windows_1252_crlf.xml");
    let xml_1252 = xml_plantilla("cfdi", "JOSÉ PÉREZ NÚÑEZ", "\r\n")
        .replace(r#"encoding="UTF-8""#, r#"encoding="ISO-8859-1""#);
    fs::write(&f_win_1252, encode_windows_1252(&xml_1252)).unwrap();

    // (d) macOS NFD en nombre de empleado + LF
    let f_macos_nfd = tmp_xml.path().join("macos_nfd_lf.xml");
    let nombre_nfd = "JOSE\u{0301} PE\u{0301}REZ NU\u{0301}N\u{0303}EZ";
    fs::write(&f_macos_nfd, xml_plantilla("cfdi", nombre_nfd, "\n").as_bytes()).unwrap();

    let emp_linux = parse_xml_file(&f_linux).expect("parsear Linux UTF-8 LF");
    let emp_win_bom = parse_xml_file(&f_win_bom).expect("parsear Windows BOM CRLF CFDI:");
    let emp_win_1252 = parse_xml_file(&f_win_1252).expect("parsear Windows-1252 CRLF");
    let emp_macos = parse_xml_file(&f_macos_nfd).expect("parsear macOS NFD LF");

    let esperado_pago = NaiveDate::from_ymd_opt(2025, 3, 15);
    let esperado_ini = NaiveDate::from_ymd_opt(2025, 3, 1);
    let esperado_fin = NaiveDate::from_ymd_opt(2025, 3, 15);

    for (etiqueta, emp) in [
        ("Linux UTF-8 LF", &emp_linux),
        ("Windows BOM CRLF CFDI:", &emp_win_bom),
        ("Windows-1252 CRLF", &emp_win_1252),
        ("macOS NFD LF", &emp_macos),
    ] {
        assert_eq!(emp.uuid.as_deref(), Some(uuid_fijo), "{etiqueta}: uuid");
        assert_eq!(emp.nomina.fechapago, esperado_pago, "{etiqueta}: fecha_pago");
        assert_eq!(emp.nomina.fechainicialpago, esperado_ini, "{etiqueta}: fecha_inicial_pago");
        assert_eq!(emp.nomina.fechafinalpago, esperado_fin, "{etiqueta}: fecha_final_pago");
        assert_eq!(emp.nomina.total_sueldos, Some(7500.0), "{etiqueta}: total_sueldos");
        assert_eq!(emp.nomina.numdiaspagados, Some(15.0), "{etiqueta}: num_dias_pagados");
        assert_eq!(
            normalizar_nombre_busqueda(emp.nombre.as_deref().unwrap_or("")),
            normalizar_nombre_busqueda("JOSÉ PÉREZ NÚÑEZ"),
            "{etiqueta}: nombre normalizado NFC"
        );
    }

    // ------------------------------------------------------------------------
    // 5.3 Paridad de limpieza de texto PDF (CRLF+BOM vs LF+NFC vs LF+NFD)
    // ------------------------------------------------------------------------
    let patterns = initialize_patterns().expect("initialize_patterns");
    let sua_lf_nfc = concat!(
        "SISTEMA ÚNICO DE AUTODETERMINACIÓN\n",
        "Cédula de Determinación de Cuotas\n",
        "Registro Patronal: Y55-12345-10-1   Delegación IMSS: 01\n",
        "Días  SDI  CF\n",
        "12-34-56-7890-1  PELJ800101ABC  31  500.00  120.00\n"
    );
    let sua_win_bom_crlf = format!("\u{feff}{}", sua_lf_nfc.replace('\n', "\r\n"));
    let sua_mac_nfd = concat!(
        "SISTEMA U\u{0301}NICO DE AUTODETERMINACIO\u{0301}N\n",
        "Ce\u{0301}dula de Determinacio\u{0301}n de Cuotas\n",
        "Registro Patronal: Y55-12345-10-1   Delegacio\u{0301}n IMSS: 01\n",
        "Di\u{0301}as  SDI  CF\n",
        "12-34-56-7890-1  PELJ800101ABC  31  500.00  120.00\n"
    );

    let limpio_linux = clean_text(sua_lf_nfc, &patterns);
    let limpio_win = clean_text(&sua_win_bom_crlf, &patterns);
    let limpio_mac = clean_text(sua_mac_nfd, &patterns);

    assert_eq!(
        limpio_win, limpio_linux,
        "clean_text debe producir salida idéntica para Windows BOM+CRLF y Linux LF+NFC"
    );
    assert!(!limpio_win.contains('\r') && !limpio_win.contains('\u{feff}'));
    assert!(!limpio_mac.contains('\r') && !limpio_mac.contains('\u{feff}'));
    assert!(es_encabezado_sua_multiplataforma(sua_lf_nfc));
    assert!(es_encabezado_sua_multiplataforma(&sua_win_bom_crlf));
    assert!(es_encabezado_sua_multiplataforma(sua_mac_nfd));

    // ------------------------------------------------------------------------
    // 5.4 Invarianza de fechas ISO-8601 (YYYY-MM-DD) entre zonas horarias
    // ------------------------------------------------------------------------
    let fecha_iso = "2025-03-01";
    let fecha_fin_iso = "2025-03-31";
    let d_ini = NaiveDate::parse_from_str(fecha_iso, "%Y-%m-%d").unwrap();
    let d_fin = NaiveDate::parse_from_str(fecha_fin_iso, "%Y-%m-%d").unwrap();

    let zonas: [(&str, FixedOffset); 4] = [
        ("UTC", FixedOffset::east_opt(0).unwrap()),
        ("UTC-6 (Mexico)", FixedOffset::west_opt(6 * 3600).unwrap()),
        ("UTC-8 (Pacific)", FixedOffset::west_opt(8 * 3600).unwrap()),
        ("UTC+2 (Europe)", FixedOffset::east_opt(2 * 3600).unwrap()),
    ];
    for (nombre_tz, offset) in zonas {
        // Un NaiveDate ISO-8601 convertido con su propio mediodía/inicio local y formateado
        // siempre preserva la fecha calendario exacta sin corrimientos de ±1 día.
        let dt_local = offset
            .from_local_datetime(&d_ini.and_hms_opt(0, 0, 0).unwrap())
            .single()
            .expect("fecha válida en zona");
        assert_eq!(
            dt_local.date_naive().format("%Y-%m-%d").to_string(),
            fecha_iso,
            "{nombre_tz}: fecha calendario ISO-8601 no debe correrse"
        );
        // Comparación puramente ISO-8601 sobre NaiveDate es independiente de UTC/zona horaria
        let dt_utc = Utc.from_utc_datetime(&d_fin.and_hms_opt(0, 0, 0).unwrap());
        assert!(
            dt_local.date_naive() < dt_utc.date_naive(),
            "{nombre_tz}: comparación ISO-8601 estable"
        );
        assert_eq!(
            (d_fin - d_ini).num_days() + 1,
            31,
            "{nombre_tz}: días de marzo 2025 siempre son 31"
        );
    }

    // ------------------------------------------------------------------------
    // 5.5 Auto-sync de Reporte Liquidaciones con fila FUERA_PERIODO previa
    //     (prueba de regresión de Windows Root Cause 1A)
    // ------------------------------------------------------------------------
    let env = EntornoQa::nuevo();
    {
        let mut c = env.pool.get().expect("cliente auto-sync reporte liquidaciones");
        let (_id_cliente, id_rp, id_rev, id_emp) =
            crear_entidades_base(&mut c, "Constructora WinQA", "Y5512345101", "Rev Marzo 2025");

        // Obra únicamente en marzo 2025 (universo = 2025-03)
        c.execute(
            "INSERT INTO registros_obras
                (id_revision, id_registro_patronal, numero, fecha_inicio, fecha_fin, creado_usuario)
             VALUES ($1, $2, 'OBRA-2025-03', '2025-03-01', '2025-03-31', 1)",
            &[&id_rev, &id_rp],
        )
        .expect("insertar obra marzo 2025");

        // Sembrar una liquidación de ENERO 2025 + una fila existente en `reportes_liquidaciones`
        // con estado = 'FUERA_PERIODO' (esto deja count_rep_liq == 1, lo que antes bloqueaba el auto-sync).
        let id_liq_ene: Uuid = c
            .query_one(
                "INSERT INTO liquidaciones
                    (id_registro_patronal, id_empleado, mes_periodo, mes_periodo_int, anio_periodo, nombre_archivo)
                 VALUES ($1, $2, 'ENERO', 1, 2025, 'Cedula_Enero_2025.pdf')
                 RETURNING id",
                &[&id_rp, &id_emp],
            )
            .expect("insertar liquidación enero")
            .get(0);

        c.execute(
            "INSERT INTO reportes_liquidaciones
                (id_liquidacion, id_empleado, mes_periodo, mes_periodo_int, anio_periodo,
                 nombre_archivo, id_registro_patronal, id_revision, estado)
             VALUES ($1, $2, 'ENERO', 1, 2025, 'Cedula_Enero_2025.pdf', $3, $4, 'FUERA_PERIODO')",
            &[&id_liq_ene, &id_emp, &id_rp, &id_rev],
        )
        .expect("sembrar reporte FUERA_PERIODO enero");

        let count_rep_previo: i64 = c
            .query_one(
                "SELECT COUNT(*) FROM reportes_liquidaciones WHERE id_revision = $1",
                &[&id_rev],
            )
            .unwrap()
            .get(0);
        assert_eq!(count_rep_previo, 1, "Debe existir exactamente 1 fila FUERA_PERIODO previa");

        // Ahora llega una nueva cédula de MARZO 2025 en `liquidaciones` (simulando sincronización
        // en segundo plano en Windows) SIN invocar manualmente `sync_reportes_liquidaciones_for_revision`.
        let id_liq_mar: Uuid = c
            .query_one(
                "INSERT INTO liquidaciones
                    (id_registro_patronal, id_empleado, mes_periodo, mes_periodo_int, anio_periodo, nombre_archivo)
                 VALUES ($1, $2, 'MARZO', 3, 2025, 'Cedula_Marzo_2025.pdf')
                 RETURNING id",
                &[&id_rp, &id_emp],
            )
            .expect("insertar liquidación marzo")
            .get(0);

        c.execute(
            "INSERT INTO detalles_liquidaciones
                (id_liquidacion, clave, fecha, dias, sdi, cf, patronal, obrera, subtotal)
             VALUES ($1, 'ALTA', '2025-03-01', 31, 500.0, 120.0, 450.0, 90.0, 540.0)",
            &[&id_liq_mar],
        )
        .expect("insertar detalle liquidación marzo");

        // Llamar directamente a `fetch_reporte_liquidaciones`: debe detectar la cédula faltante en universo,
        // auto-sincronizarla y devolverla inmediatamente.
        let filas = fetch_reporte_liquidaciones(&mut c, id_rev)
            .expect("fetch_reporte_liquidaciones debe auto-sincronizar marzo 2025");

        assert!(
            !filas.is_empty(),
            "fetch_reporte_liquidaciones debe devolver la cédula de 2025-03 auto-sincronizada"
        );
        assert!(
            filas
                .iter()
                .any(|f| f.anio_periodo == 2025 && f.mes_periodo_int == 3 && f.estado == "ACTIVO"),
            "Debe existir la fila ACTIVO de 2025-03; filas obtenidas: {:?}",
            filas
                .iter()
                .map(|f| (f.anio_periodo, f.mes_periodo_int, &f.estado))
                .collect::<Vec<_>>()
        );
        assert!(
            filas.iter().all(|f| !(f.anio_periodo == 2025 && f.mes_periodo_int == 1)),
            "No debe devolverse la fila 2025-01 FUERA_PERIODO"
        );
    }
    env.cerrar();
}
