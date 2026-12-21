//! Funciones SQL propias registradas en **cada** conexión SQLite (app, sincronización e hidratación).
//!
//! Reproducen la semántica de PostgreSQL que el código de la app y los disparadores locales dan por hecha:
//!
//! | Función | Por qué |
//! |---|---|
//! | `upper(x)`, `lower(x)` | Las de SQLite solo cambian ASCII: `ñ`, `á`… quedaban en minúscula (3.3) |
//! | `like(p, x[, esc])` | `LIKE` sin distinguir mayúsculas también fuera de ASCII (sustituye a `ILIKE`) |
//! | `round(x[, n])` | Redondeo decimal "lejos de cero" como `ROUND(x::numeric, n)` (no binario) |
//! | `regexp_replace(s, patrón, reemplazo[, banderas])` | Banderas `g` e `i` de PostgreSQL; `\1` como en PG |
//! | `btrim(s[, caracteres])`, `left`, `right`, `strpos`, `lpad`, `rpad`, `split_part` | Mismo resultado que en PG |
//! | `greatest(...)`, `least(...)` | Ignoran los `NULL` como en PG (`max`/`min` de SQLite devuelven `NULL`) |
//! | `now()` | Instante UTC ISO-8601 con microsegundos, el mismo formato que guarda la app |
//! | `uuidv7()` | UUIDv7 de 16 bytes, como el `DEFAULT uuidv7()` del servidor |
//! | `to_char(fecha, formato)` | Fechas e instantes con `YYYY MM DD HH24 HH12 MI SS MS AM`; los instantes en hora local |
//! | `make_date(a, m, d)` | Fecha `YYYY-MM-DD` |
//! | `validar_tope_obra(...)` | Regla del disparador `check_reportes_detalles_liquidaciones_tope_dias` de PG (ver [`observacion_tope_obra`]) |
//! | `array_agg(x)` (agregado) | Arreglo JSON (los UUID como texto): la capa de datos lo lee como `Vec<T>` |
//! | `bool_or(x)`, `bool_and(x)` (agregados) | Como en PG: ignoran `NULL`; sin filas dan `NULL` |
//!
//! Se registran con `sqlite3_create_function_v2` (el mismo mecanismo que usa `sqlx` para `REGEXP`).

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void};
use std::str::FromStr;

use libsqlite3_sys as ffi;
use regex::Regex;
use rust_decimal::{Decimal, RoundingStrategy};

/// Valor de entrada o salida de una función.
#[derive(Debug, Clone, PartialEq)]
pub enum V {
    Nulo,
    Entero(i64),
    Real(f64),
    Texto(String),
    Blob(Vec<u8>),
}

impl V {
    fn texto(&self) -> Option<Cow<'_, str>> {
        match self {
            V::Nulo => None,
            V::Entero(i) => Some(Cow::Owned(i.to_string())),
            V::Real(f) => Some(Cow::Owned(f.to_string())),
            V::Texto(t) => Some(Cow::Borrowed(t)),
            V::Blob(b) => Some(String::from_utf8_lossy(b)),
        }
    }

    fn entero(&self) -> Option<i64> {
        match self {
            V::Entero(i) => Some(*i),
            V::Real(f) => Some(*f as i64),
            V::Texto(t) => t.trim().parse().ok(),
            _ => None,
        }
    }

    fn numero(&self) -> Option<f64> {
        match self {
            V::Entero(i) => Some(*i as f64),
            V::Real(f) => Some(*f),
            V::Texto(t) => t.trim().parse().ok(),
            _ => None,
        }
    }
}

type Funcion = fn(&[V]) -> Result<V, String>;

/// Registra todas las funciones en la conexión.
///
/// # Safety
/// `db` debe ser un handle válido y abierto, usado solo por el hilo que lo tiene bloqueado.
pub unsafe fn registrar(db: *mut ffi::sqlite3) -> Result<(), String> {
    let det = ffi::SQLITE_UTF8 | ffi::SQLITE_DETERMINISTIC;
    let lista: &[(&[u8], c_int, c_int, Funcion)] = &[
        (b"upper\0", 1, det, f_upper),
        (b"lower\0", 1, det, f_lower),
        (b"like\0", 2, det, f_like),
        (b"like\0", 3, det, f_like),
        (b"round\0", 1, det, f_round),
        (b"round\0", 2, det, f_round),
        (b"regexp_replace\0", 3, det, f_regexp_replace),
        (b"regexp_replace\0", 4, det, f_regexp_replace),
        (b"btrim\0", 1, det, f_btrim),
        (b"btrim\0", 2, det, f_btrim),
        (b"left\0", 2, det, f_left),
        (b"right\0", 2, det, f_right),
        (b"strpos\0", 2, det, f_strpos),
        (b"lpad\0", 2, det, f_lpad),
        (b"lpad\0", 3, det, f_lpad),
        (b"rpad\0", 2, det, f_rpad),
        (b"rpad\0", 3, det, f_rpad),
        (b"split_part\0", 3, det, f_split_part),
        (b"greatest\0", -1, det, f_greatest),
        (b"least\0", -1, det, f_least),
        (b"now\0", 0, ffi::SQLITE_UTF8, f_now),
        (b"uuidv7\0", 0, ffi::SQLITE_UTF8, f_uuidv7),
        (b"to_char\0", 2, det, f_to_char),
        (b"make_date\0", 3, det, f_make_date),
        (b"validar_tope_obra\0", 11, det, f_validar_tope_obra),
    ];
    for (nombre, n, banderas, f) in lista {
        // SAFETY: el nombre termina en \0; el puntero de usuario es un `fn` (vive siempre).
        let rc = unsafe {
            ffi::sqlite3_create_function_v2(
                db,
                nombre.as_ptr().cast(),
                *n,
                *banderas,
                *f as *mut c_void,
                Some(trampolin),
                None,
                None,
                None,
            )
        };
        if rc != ffi::SQLITE_OK {
            let n = String::from_utf8_lossy(&nombre[..nombre.len() - 1]).into_owned();
            return Err(format!("no se pudo registrar la función SQL {n} (código {rc})"));
        }
    }
    let agregados: &[(&[u8], Final)] =
        &[(b"array_agg\0", final_array_agg), (b"bool_or\0", final_bool_or), (b"bool_and\0", final_bool_and)];
    for (nombre, f) in agregados {
        // SAFETY: igual que arriba; el estado de cada grupo se libera en `agregado_final`.
        let rc = unsafe {
            ffi::sqlite3_create_function_v2(
                db,
                nombre.as_ptr().cast(),
                1,
                ffi::SQLITE_UTF8,
                *f as *mut c_void,
                None,
                Some(agregado_paso),
                Some(agregado_final),
                None,
            )
        };
        if rc != ffi::SQLITE_OK {
            let n = String::from_utf8_lossy(&nombre[..nombre.len() - 1]).into_owned();
            return Err(format!("no se pudo registrar el agregado SQL {n} (código {rc})"));
        }
    }
    Ok(())
}

type Final = fn(Vec<V>) -> Result<V, String>;

unsafe extern "C" fn agregado_paso(ctx: *mut ffi::sqlite3_context, _n: c_int, argv: *mut *mut ffi::sqlite3_value) {
    // SAFETY: la memoria del contexto de agregado la reserva SQLite (en ceros) y vive hasta el final del grupo;
    // guarda un puntero a un `Vec` en el montón que se libera en `agregado_final`.
    unsafe {
        let p = ffi::sqlite3_aggregate_context(ctx, std::mem::size_of::<*mut Vec<V>>() as c_int) as *mut *mut Vec<V>;
        if p.is_null() {
            ffi::sqlite3_result_error_nomem(ctx);
            return;
        }
        if (*p).is_null() {
            *p = Box::into_raw(Box::new(Vec::new()));
        }
        (**p).push(leer(*argv));
    }
}

unsafe extern "C" fn agregado_final(ctx: *mut ffi::sqlite3_context) {
    // SAFETY: ver `agregado_paso`; con tamaño 0 SQLite no reserva nada si el grupo no tuvo filas.
    unsafe {
        let f: Final = std::mem::transmute::<*mut c_void, Final>(ffi::sqlite3_user_data(ctx));
        let p = ffi::sqlite3_aggregate_context(ctx, 0) as *mut *mut Vec<V>;
        let valores = if p.is_null() || (*p).is_null() { Vec::new() } else { *Box::from_raw(*p) };
        let r = std::panic::catch_unwind(|| f(valores)).unwrap_or_else(|_| Err("pánico en un agregado SQL".into()));
        resultado(ctx, r);
    }
}

unsafe fn leer(v: *mut ffi::sqlite3_value) -> V {
    // SAFETY: SQLite garantiza que los argumentos son válidos durante la llamada.
    unsafe {
        match ffi::sqlite3_value_type(v) {
            ffi::SQLITE_INTEGER => V::Entero(ffi::sqlite3_value_int64(v)),
            ffi::SQLITE_FLOAT => V::Real(ffi::sqlite3_value_double(v)),
            ffi::SQLITE_TEXT => {
                let p = ffi::sqlite3_value_text(v);
                let n = ffi::sqlite3_value_bytes(v);
                if p.is_null() {
                    V::Texto(String::new())
                } else {
                    let b = std::slice::from_raw_parts(p, n as usize);
                    V::Texto(String::from_utf8_lossy(b).into_owned())
                }
            }
            ffi::SQLITE_BLOB => {
                let p = ffi::sqlite3_value_blob(v) as *const u8;
                let n = ffi::sqlite3_value_bytes(v);
                if p.is_null() { V::Blob(Vec::new()) } else { V::Blob(std::slice::from_raw_parts(p, n as usize).to_vec()) }
            }
            _ => V::Nulo,
        }
    }
}

unsafe extern "C" fn trampolin(ctx: *mut ffi::sqlite3_context, n: c_int, argv: *mut *mut ffi::sqlite3_value) {
    // SAFETY: el puntero de usuario se registró como `Funcion`; los argumentos son válidos durante la llamada.
    unsafe {
        let f: Funcion = std::mem::transmute::<*mut c_void, Funcion>(ffi::sqlite3_user_data(ctx));
        let args: Vec<V> = (0..n.max(0) as usize).map(|i| leer(*argv.add(i))).collect();
        let r = std::panic::catch_unwind(|| f(&args)).unwrap_or_else(|_| Err("pánico en una función SQL".into()));
        resultado(ctx, r);
    }
}

unsafe fn resultado(ctx: *mut ffi::sqlite3_context, r: Result<V, String>) {
    // SAFETY: `ctx` es el contexto de la llamada en curso; SQLite copia texto y blobs (SQLITE_TRANSIENT).
    unsafe {
        match r {
            Ok(V::Nulo) => ffi::sqlite3_result_null(ctx),
            Ok(V::Entero(i)) => ffi::sqlite3_result_int64(ctx, i),
            Ok(V::Real(f)) => ffi::sqlite3_result_double(ctx, f),
            Ok(V::Texto(t)) => {
                ffi::sqlite3_result_text(ctx, t.as_ptr() as *const c_char, t.len() as c_int, ffi::SQLITE_TRANSIENT())
            }
            Ok(V::Blob(b)) => {
                ffi::sqlite3_result_blob(ctx, b.as_ptr() as *const c_void, b.len() as c_int, ffi::SQLITE_TRANSIENT())
            }
            Err(e) => ffi::sqlite3_result_error(ctx, e.as_ptr() as *const c_char, e.len() as c_int),
        }
    }
}

fn arg(a: &[V], i: usize) -> &V {
    a.get(i).unwrap_or(&V::Nulo)
}

fn texto_o_nulo(a: &[V], i: usize, f: impl FnOnce(&str) -> String) -> Result<V, String> {
    Ok(match arg(a, i).texto() {
        Some(t) => V::Texto(f(&t)),
        None => V::Nulo,
    })
}

fn f_upper(a: &[V]) -> Result<V, String> {
    texto_o_nulo(a, 0, |t| t.to_uppercase())
}

fn f_lower(a: &[V]) -> Result<V, String> {
    texto_o_nulo(a, 0, |t| t.to_lowercase())
}

/// Plegado para comparar sin distinguir mayúsculas.
fn plegar(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// `LIKE` de SQLite (`%`, `_`, `ESCAPE`) sin distinguir mayúsculas en Unicode. Argumentos: patrón, texto[, escape].
fn f_like(a: &[V]) -> Result<V, String> {
    let (Some(p), Some(t)) = (arg(a, 0).texto(), arg(a, 1).texto()) else {
        return Ok(V::Nulo);
    };
    let esc = match a.get(2) {
        Some(v) => match v.texto() {
            Some(e) => {
                let mut cs = e.chars();
                match (cs.next(), cs.next()) {
                    (Some(c), None) => Some(c),
                    _ => return Err("ESCAPE expression must be a single character".into()),
                }
            }
            None => return Ok(V::Nulo),
        },
        None => None,
    };
    let p: Vec<char> = p.chars().collect();
    let t: Vec<char> = t.chars().map(plegar).collect();
    Ok(V::Entero(coincide_like(&p, &t, esc) as i64))
}

fn coincide_like(p: &[char], t: &[char], esc: Option<char>) -> bool {
    // Programación dinámica iterativa (sin recursión exponencial).
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut estrella: Option<(usize, usize)> = None;
    loop {
        if pi < p.len() {
            let c = p[pi];
            if Some(c) == esc && pi + 1 < p.len() {
                if ti < t.len() && plegar(p[pi + 1]) == t[ti] {
                    pi += 2;
                    ti += 1;
                    continue;
                }
            } else if c == '%' {
                estrella = Some((pi, ti));
                pi += 1;
                continue;
            } else if ti < t.len() && (c == '_' || plegar(c) == t[ti]) {
                pi += 1;
                ti += 1;
                continue;
            }
        } else if ti == t.len() {
            return true;
        }
        match estrella {
            Some((sp, st)) if st < t.len() => {
                estrella = Some((sp, st + 1));
                pi = sp + 1;
                ti = st + 1;
            }
            _ => return false,
        }
    }
}

/// Decimal con los 15 dígitos significativos con que PostgreSQL convierte `float8` a `numeric`.
pub fn decimal_de_f64(f: f64) -> Option<Decimal> {
    if !f.is_finite() {
        return None;
    }
    let s = format!("{:.*e}", 14, f);
    Decimal::from_scientific(&s).ok().or_else(|| Decimal::from_str(&f.to_string()).ok())
}

/// Redondeo "lejos de cero" a `n` decimales, como `ROUND(x::numeric, n)` de PostgreSQL.
pub fn redondear(f: f64, n: i64) -> f64 {
    use rust_decimal::prelude::ToPrimitive;
    let Some(d) = decimal_de_f64(f) else { return f };
    if n < 0 {
        let factor = Decimal::from(10i64.pow((-n).min(18) as u32));
        let r = (d / factor).round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero) * factor;
        return r.to_f64().unwrap_or(f);
    }
    d.round_dp_with_strategy(n.min(28) as u32, RoundingStrategy::MidpointAwayFromZero).to_f64().unwrap_or(f)
}

fn f_round(a: &[V]) -> Result<V, String> {
    let n = match a.get(1) {
        Some(V::Nulo) => return Ok(V::Nulo),
        Some(v) => v.entero().ok_or("round: los decimales deben ser enteros")?,
        None => 0,
    };
    Ok(match arg(a, 0) {
        V::Nulo => V::Nulo,
        V::Entero(i) if n >= 0 => V::Real(*i as f64),
        otro => match otro.numero() {
            Some(f) => V::Real(redondear(f, n)),
            None => V::Real(0.0),
        },
    })
}

thread_local! {
    static REGEX: RefCell<HashMap<(String, bool), Regex>> = RefCell::new(HashMap::new());
}

fn regex(patron: &str, insensible: bool) -> Result<Regex, String> {
    REGEX.with(|c| {
        let mut c = c.borrow_mut();
        let clave = (patron.to_string(), insensible);
        if let Some(r) = c.get(&clave) {
            return Ok(r.clone());
        }
        let r = regex::RegexBuilder::new(patron)
            .case_insensitive(insensible)
            .build()
            .map_err(|e| format!("expresión regular inválida '{patron}': {e}"))?;
        if c.len() > 256 {
            c.clear();
        }
        c.insert(clave, r.clone());
        Ok(r)
    })
}

/// Convierte el reemplazo de PostgreSQL (`\1`, `\&`) al del crate `regex` (`${1}`, `${0}`).
fn reemplazo_pg(r: &str) -> String {
    let mut out = String::with_capacity(r.len());
    let mut cs = r.chars().peekable();
    while let Some(c) = cs.next() {
        match c {
            '$' => out.push_str("$$"),
            '\\' => match cs.peek().copied() {
                Some(d) if d.is_ascii_digit() => {
                    cs.next();
                    out.push_str(&format!("${{{d}}}"));
                }
                Some('&') => {
                    cs.next();
                    out.push_str("${0}");
                }
                Some('\\') => {
                    cs.next();
                    out.push('\\');
                }
                _ => out.push('\\'),
            },
            otro => out.push(otro),
        }
    }
    out
}

fn f_regexp_replace(a: &[V]) -> Result<V, String> {
    let (Some(s), Some(p), Some(r)) = (arg(a, 0).texto(), arg(a, 1).texto(), arg(a, 2).texto()) else {
        return Ok(V::Nulo);
    };
    let banderas = a.get(3).and_then(|v| v.texto()).map(|b| b.into_owned()).unwrap_or_default();
    let re = regex(&p, banderas.contains('i'))?;
    let rep = reemplazo_pg(&r);
    let out = if banderas.contains('g') { re.replace_all(&s, rep.as_str()) } else { re.replace(&s, rep.as_str()) };
    Ok(V::Texto(out.into_owned()))
}

fn f_btrim(a: &[V]) -> Result<V, String> {
    let quitar: Vec<char> = match a.get(1) {
        Some(v) => match v.texto() {
            Some(t) => t.chars().collect(),
            None => return Ok(V::Nulo),
        },
        None => vec![' '],
    };
    texto_o_nulo(a, 0, |t| t.trim_matches(|c| quitar.contains(&c)).to_string())
}

fn f_left(a: &[V]) -> Result<V, String> {
    let Some(n) = arg(a, 1).entero() else { return Ok(V::Nulo) };
    texto_o_nulo(a, 0, |t| {
        let total = t.chars().count() as i64;
        let k = if n >= 0 { n.min(total) } else { (total + n).max(0) };
        t.chars().take(k as usize).collect()
    })
}

fn f_right(a: &[V]) -> Result<V, String> {
    let Some(n) = arg(a, 1).entero() else { return Ok(V::Nulo) };
    texto_o_nulo(a, 0, |t| {
        let total = t.chars().count() as i64;
        let k = if n >= 0 { n.min(total) } else { (total + n).max(0) };
        t.chars().skip((total - k) as usize).collect()
    })
}

fn f_strpos(a: &[V]) -> Result<V, String> {
    let (Some(s), Some(sub)) = (arg(a, 0).texto(), arg(a, 1).texto()) else { return Ok(V::Nulo) };
    Ok(V::Entero(match s.find(sub.as_ref()) {
        Some(b) => s[..b].chars().count() as i64 + 1,
        None => 0,
    }))
}

fn rellenar(a: &[V], izquierda: bool) -> Result<V, String> {
    let Some(n) = arg(a, 1).entero() else { return Ok(V::Nulo) };
    let relleno: Vec<char> = match a.get(2) {
        Some(v) => match v.texto() {
            Some(t) => t.chars().collect(),
            None => return Ok(V::Nulo),
        },
        None => vec![' '],
    };
    texto_o_nulo(a, 0, |t| {
        let n = n.max(0) as usize;
        let cs: Vec<char> = t.chars().collect();
        if cs.len() >= n || relleno.is_empty() {
            return cs.into_iter().take(n).collect();
        }
        let extra: String = relleno.iter().cycle().take(n - cs.len()).collect();
        let t: String = cs.into_iter().collect();
        if izquierda { extra + &t } else { t + &extra }
    })
}

fn f_lpad(a: &[V]) -> Result<V, String> {
    rellenar(a, true)
}

fn f_rpad(a: &[V]) -> Result<V, String> {
    rellenar(a, false)
}

fn f_split_part(a: &[V]) -> Result<V, String> {
    let (Some(s), Some(d), Some(n)) = (arg(a, 0).texto(), arg(a, 1).texto(), arg(a, 2).entero()) else {
        return Ok(V::Nulo);
    };
    if n == 0 {
        return Err("split_part: el campo no puede ser 0".into());
    }
    if d.is_empty() {
        return Ok(V::Texto(if n == 1 || n == -1 { s.into_owned() } else { String::new() }));
    }
    let partes: Vec<&str> = s.split(d.as_ref()).collect();
    let i = if n > 0 { n - 1 } else { partes.len() as i64 + n };
    Ok(V::Texto(if i >= 0 { partes.get(i as usize).map(|p| p.to_string()).unwrap_or_default() } else { String::new() }))
}

fn comparar(x: &V, y: &V) -> std::cmp::Ordering {
    match (x.numero(), y.numero(), x, y) {
        (Some(a), Some(b), V::Entero(_) | V::Real(_), V::Entero(_) | V::Real(_)) => {
            a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal)
        }
        _ => x.texto().unwrap_or_default().cmp(&y.texto().unwrap_or_default()),
    }
}

fn extremo(a: &[V], mayor: bool) -> Result<V, String> {
    let mut mejor: Option<&V> = None;
    for v in a.iter().filter(|v| **v != V::Nulo) {
        mejor = Some(match mejor {
            None => v,
            Some(m) => {
                let o = comparar(v, m);
                if (mayor && o.is_gt()) || (!mayor && o.is_lt()) { v } else { m }
            }
        });
    }
    Ok(mejor.cloned().unwrap_or(V::Nulo))
}

fn f_greatest(a: &[V]) -> Result<V, String> {
    extremo(a, true)
}

fn f_least(a: &[V]) -> Result<V, String> {
    extremo(a, false)
}

fn f_now(_a: &[V]) -> Result<V, String> {
    Ok(V::Texto(chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()))
}

fn f_uuidv7(_a: &[V]) -> Result<V, String> {
    Ok(V::Blob(uuid::Uuid::now_v7().as_bytes().to_vec()))
}

/// Fecha (`YYYY-MM-DD`, sin zona) o instante (convertido a la hora local, como la sesión de PostgreSQL).
enum Momento {
    Fecha(chrono::NaiveDate),
    Instante(chrono::DateTime<chrono::Local>),
}

fn momento(t: &str) -> Option<Momento> {
    use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
    let t = t.trim();
    if t.len() == 10 {
        return NaiveDate::parse_from_str(t, "%Y-%m-%d").ok().map(Momento::Fecha);
    }
    if let Ok(d) = DateTime::parse_from_rfc3339(t) {
        return Some(Momento::Instante(d.with_timezone(&chrono::Local)));
    }
    for f in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"] {
        if let Ok(d) = NaiveDateTime::parse_from_str(t.trim_end_matches('Z'), f) {
            return Some(Momento::Instante(Utc.from_utc_datetime(&d).with_timezone(&chrono::Local)));
        }
    }
    None
}

/// `to_char` de PostgreSQL para fechas: YYYY, MM, DD, HH24, HH12, HH, MI, SS, MS y AM/PM; el resto es literal.
fn f_to_char(a: &[V]) -> Result<V, String> {
    use chrono::{Datelike, Timelike};
    let (Some(x), Some(fmt)) = (arg(a, 0).texto(), arg(a, 1).texto()) else { return Ok(V::Nulo) };
    let Some(m) = momento(&x) else {
        return Err(format!("to_char: '{x}' no es una fecha"));
    };
    let (fecha, hora) = match m {
        Momento::Fecha(d) => (d, chrono::NaiveTime::MIN),
        Momento::Instante(i) => (i.date_naive(), i.time()),
    };
    let tokens: [(&str, String); 11] = [
        ("YYYY", format!("{:04}", fecha.year())),
        ("HH24", format!("{:02}", hora.hour())),
        ("HH12", format!("{:02}", hora.hour12().1)),
        ("HH", format!("{:02}", hora.hour12().1)),
        ("MI", format!("{:02}", hora.minute())),
        ("MS", format!("{:03}", hora.nanosecond() / 1_000_000)),
        ("MM", format!("{:02}", fecha.month())),
        ("DD", format!("{:02}", fecha.day())),
        ("SS", format!("{:02}", hora.second())),
        ("AM", if hora.hour12().0 { "PM".into() } else { "AM".into() }),
        ("PM", if hora.hour12().0 { "PM".into() } else { "AM".into() }),
    ];
    let mut out = String::new();
    let mut resto: &str = &fmt;
    'fuera: while !resto.is_empty() {
        for (t, v) in &tokens {
            if let Some(r) = resto.strip_prefix(t) {
                out.push_str(v);
                resto = r;
                continue 'fuera;
            }
        }
        let c = resto.chars().next().expect("no vacío");
        out.push(c);
        resto = &resto[c.len_utf8()..];
    }
    Ok(V::Texto(out))
}

fn f_make_date(a: &[V]) -> Result<V, String> {
    let (Some(y), Some(m), Some(d)) = (arg(a, 0).entero(), arg(a, 1).entero(), arg(a, 2).entero()) else {
        return Ok(V::Nulo);
    };
    let fecha = (|| {
        let yi = i32::try_from(y).ok()?;
        let mu = u32::try_from(m).ok()?;
        let du = u32::try_from(d).ok()?;
        chrono::NaiveDate::from_ymd_opt(yi, mu, du)
    })();
    fecha
        .map(|f| V::Texto(f.format("%Y-%m-%d").to_string()))
        .ok_or_else(|| format!("make_date: fecha inválida {y}-{m}-{d}"))
}

/// Datos de un tramo de reporte para [`observacion_tope_obra`]; el disparador local los junta en SQL.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TramoTope {
    /// `dias_registro_obra` del tramo.
    pub dias_obra: Option<i64>,
    /// `dias` de cédula del tramo.
    pub dias: Option<i64>,
    /// El tramo tiene obra (`id_registro_obra` no nulo).
    pub con_obra: bool,
    /// Vigencia de la obra (`fecha_inicio`, `fecha_fin`).
    pub obra_ini: Option<chrono::NaiveDate>,
    pub obra_fin: Option<chrono::NaiveDate>,
    /// Mes (`UPPER(TRIM(mes_periodo))`) y año del reporte.
    pub mes: Option<String>,
    pub anio: Option<i64>,
    /// El reporte tiene empleado.
    pub con_empleado: bool,
    /// Movimientos del empleado en el mes: (es baja, fecha).
    pub movimientos: Vec<(bool, chrono::NaiveDate)>,
    /// Suma de días de obra de los otros tramos del mismo movimiento (misma clave y fecha).
    pub otros_dias: i64,
    /// Número de obra de cada otro tramo del mismo movimiento ya vinculado a esta misma obra.
    pub repetidas: Vec<String>,
}

fn mes_numero(mes: &str) -> Option<u32> {
    const MESES: [&str; 12] = [
        "ENERO", "FEBRERO", "MARZO", "ABRIL", "MAYO", "JUNIO", "JULIO", "AGOSTO", "SEPTIEMBRE", "OCTUBRE", "NOVIEMBRE",
        "DICIEMBRE",
    ];
    let norm = mes.trim().to_uppercase();
    if let Ok(n) = norm.parse::<u32>()
        && (1..=12).contains(&n)
    {
        return Some(n);
    }
    if norm == "SETIEMBRE" {
        return Some(9);
    }
    MESES.iter().position(|m| *m == norm).map(|i| i as u32 + 1)
}

fn dias_traslape(a: chrono::NaiveDate, b: chrono::NaiveDate, c: chrono::NaiveDate, d: chrono::NaiveDate) -> i64 {
    let (s, e) = (a.max(c), b.min(d));
    if s <= e { (e - s).num_days() + 1 } else { 0 }
}

/// Observación de validación de un tramo con obra, o `None` si no tiene inconsistencias. Misma regla y mismos
/// textos que la función `check_reportes_detalles_liquidaciones_tope_dias` del servidor (disparador BEFORE de
/// PostgreSQL): tope de 31 días, vigencia de la obra en el mes, días activos del trabajador según sus
/// movimientos ALTA/BAJA/REINGRESO, suma de días entre obras del mismo movimiento y obra repetida.
pub fn observacion_tope_obra(t: &TramoTope) -> Option<String> {
    let mut obs: Vec<String> = Vec::new();
    if let Some(d) = t.dias_obra {
        if d < 0 {
            obs.push(format!("Los días de obra no pueden ser negativos ({d})."));
        } else if d > 31 {
            obs.push(format!("Los días de obra ({d}) exceden el tope mensual de 31 días."));
        }
    }
    let dias_obra = t.dias_obra.unwrap_or(0);
    if !t.con_obra || dias_obra <= 0 || !t.con_empleado {
        return (!obs.is_empty()).then(|| obs.join(" | "));
    }
    let (Some(mes), Some(anio)) = (t.mes.as_deref(), t.anio) else {
        return (!obs.is_empty()).then(|| obs.join(" | "));
    };
    let Some(inicio_mes) = mes_numero(mes).and_then(|m| chrono::NaiveDate::from_ymd_opt(anio as i32, m, 1)) else {
        return (!obs.is_empty()).then(|| obs.join(" | "));
    };
    let fin_mes = inicio_mes.checked_add_months(chrono::Months::new(1)).and_then(|f| f.pred_opt()).unwrap_or(inicio_mes);
    let obra_ini = inicio_mes.max(t.obra_ini.unwrap_or(inicio_mes));
    let obra_fin = fin_mes.min(t.obra_fin.unwrap_or(fin_mes));
    let con_fechas = t.obra_ini.is_some() || t.obra_fin.is_some();
    if con_fechas && (obra_ini > fin_mes || obra_fin < inicio_mes || obra_ini > obra_fin) {
        obs.push(format!("La obra no tiene vigencia en el periodo {mes}/{anio}."));
    }

    let mut movs = t.movimientos.clone();
    // Por fecha y, en la misma fecha, la baja primero (ORDER BY fecha, baja DESC del original).
    movs.sort_by_key(|&(baja, f)| (f, !baja));
    let mut traslape = 0;
    if let Some(&(primera_baja, _)) = movs.first() {
        let mut desde = primera_baja.then_some(inicio_mes);
        for &(baja, fecha) in &movs {
            if baja {
                if let Some(d) = desde.take() {
                    let hasta = fecha.min(fin_mes);
                    if hasta >= d {
                        traslape += dias_traslape(d, hasta, obra_ini, obra_fin);
                    }
                }
            } else if desde.is_none() {
                desde = Some(fecha.max(inicio_mes));
            }
        }
        if let Some(d) = desde
            && fin_mes >= d {
                traslape += dias_traslape(d, fin_mes, obra_ini, obra_fin);
            }
    } else {
        traslape = dias_traslape(inicio_mes, fin_mes, obra_ini, obra_fin);
    }

    let revisar = !movs.is_empty() || con_fechas;
    if revisar && traslape == 0 {
        obs.push(format!(
            "Fechas de obra no coinciden con periodos activos del trabajador en {mes}/{anio} (vigencia: 0 días)."
        ));
    }
    if revisar && dias_obra > traslape {
        obs.push(format!("Días de obra ({dias_obra}) exceden los días de vigencia de obra ({traslape})."));
    }
    if let Some(dias) = t.dias
        && t.otros_dias + dias_obra > dias {
            obs.push(format!(
                "La suma de días de obra ({} + {dias_obra}) supera los días de cédula del empleado ({dias}).",
                t.otros_dias
            ));
        }
    for numero in &t.repetidas {
        obs.push(format!("El trabajador ya se encuentra vinculado a la obra {numero} en este periodo."));
    }
    (!obs.is_empty()).then(|| obs.join(" | "))
}

fn fecha_de(v: &V) -> Option<chrono::NaiveDate> {
    let t = v.texto()?;
    let trimmed = t.trim();
    chrono::NaiveDate::parse_from_str(trimmed.get(..10).unwrap_or(trimmed), "%Y-%m-%d").ok()
}

/// `validar_tope_obra(dias_obra, dias, con_obra, obra_ini, obra_fin, mes, anio, con_empleado, movimientos,
/// otros_dias, repetidas)`: `movimientos` es un arreglo JSON de `[es_baja, fecha]` y `repetidas` uno de números
/// de obra. Devuelve la observación o `NULL`.
fn f_validar_tope_obra(a: &[V]) -> Result<V, String> {
    let lista = |v: &V| -> Vec<serde_json::Value> {
        v.texto()
            .and_then(|t| serde_json::from_str::<Vec<serde_json::Value>>(&t).ok())
            .unwrap_or_default()
    };
    let movimientos = lista(arg(a, 8))
        .iter()
        .filter_map(|m| {
            let baja = m.get(0).and_then(|b| b.as_i64().or_else(|| b.as_bool().map(i64::from)))? != 0;
            let f = m.get(1)?.as_str()?;
            let fecha = chrono::NaiveDate::parse_from_str(f.get(..10).unwrap_or(f), "%Y-%m-%d").ok()?;
            Some((baja, fecha))
        })
        .collect();
    let repetidas = lista(arg(a, 10))
        .into_iter()
        .map(|n| match n {
            serde_json::Value::String(s) => s,
            otro => otro.to_string(),
        })
        .collect();
    let t = TramoTope {
        dias_obra: arg(a, 0).entero(),
        dias: arg(a, 1).entero(),
        con_obra: arg(a, 2).entero().unwrap_or(0) != 0,
        obra_ini: fecha_de(arg(a, 3)),
        obra_fin: fecha_de(arg(a, 4)),
        mes: arg(a, 5).texto().map(|m| m.trim().to_string()),
        anio: arg(a, 6).entero(),
        con_empleado: arg(a, 7).entero().unwrap_or(0) != 0,
        movimientos,
        otros_dias: arg(a, 9).entero().unwrap_or(0),
        repetidas,
    };
    Ok(observacion_tope_obra(&t).map_or(V::Nulo, V::Texto))
}

fn json_de(v: &V) -> serde_json::Value {
    match v {
        V::Nulo => serde_json::Value::Null,
        V::Entero(i) => serde_json::json!(i),
        V::Real(f) => serde_json::json!(f),
        V::Texto(t) => serde_json::Value::String(t.clone()),
        V::Blob(b) => match uuid::Uuid::from_slice(b) {
            Ok(u) => serde_json::Value::String(u.to_string()),
            Err(_) => serde_json::Value::String(hex::encode(b)),
        },
    }
}

/// `array_agg`: arreglo JSON; sin filas, `NULL` (como PostgreSQL).
fn final_array_agg(v: Vec<V>) -> Result<V, String> {
    if v.is_empty() {
        return Ok(V::Nulo);
    }
    Ok(V::Texto(serde_json::Value::Array(v.iter().map(json_de).collect()).to_string()))
}

fn verdad(v: &V) -> Option<bool> {
    match v {
        V::Nulo => None,
        otro => Some(otro.numero().is_some_and(|n| n != 0.0)),
    }
}

fn final_bool_or(v: Vec<V>) -> Result<V, String> {
    let vals: Vec<bool> = v.iter().filter_map(verdad).collect();
    Ok(if vals.is_empty() { V::Nulo } else { V::Entero(vals.iter().any(|b| *b) as i64) })
}

fn final_bool_and(v: Vec<V>) -> Result<V, String> {
    let vals: Vec<bool> = v.iter().filter_map(verdad).collect();
    Ok(if vals.is_empty() { V::Nulo } else { V::Entero(vals.iter().all(|b| *b) as i64) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> V {
        V::Texto(s.into())
    }

    #[test]
    fn mayusculas_unicode() {
        assert_eq!(f_upper(&[t("peña álvarez")]).unwrap(), t("PEÑA ÁLVAREZ"));
        assert_eq!(f_lower(&[t("ÑANDÚ")]).unwrap(), t("ñandú"));
        assert_eq!(f_upper(&[V::Nulo]).unwrap(), V::Nulo);
    }

    #[test]
    fn like_sin_mayusculas() {
        let l = |p: &str, x: &str| f_like(&[t(p), t(x)]).unwrap() == V::Entero(1);
        assert!(l("%peña%", "JUAN PEÑA"));
        assert!(l("a_c", "ABC"));
        assert!(!l("a_c", "ABBC"));
        assert!(l("%", ""));
        assert!(l("%b%c", "abxbc"));
        assert!(!l("abc", "abcd"));
        assert_eq!(f_like(&[t("100!%"), t("100%"), t("!")]).unwrap(), V::Entero(1));
        assert_eq!(f_like(&[t("100!%"), t("1000"), t("!")]).unwrap(), V::Entero(0));
    }

    #[test]
    fn redondeo_como_numeric() {
        assert_eq!(redondear(2.675, 2), 2.68);
        assert_eq!(redondear(1.005, 2), 1.01);
        assert_eq!(redondear(-0.5, 0), -1.0);
        assert_eq!(redondear(0.125, 2), 0.13);
        assert_eq!(redondear(1234.5, -1), 1230.0);
        assert_eq!(redondear(123456.785, 2), 123456.79);
    }

    #[test]
    fn regexp_replace_como_pg() {
        let r = |s: &str, p: &str, rep: &str, b: &str| f_regexp_replace(&[t(s), t(p), t(rep), t(b)]).unwrap();
        assert_eq!(r("A-B-C", "[^A-Za-z0-9]", "", "g"), t("ABC"));
        assert_eq!(r("A-B-C", "-", "", ""), t("AB-C"));
        assert_eq!(r("abc", "B", "x", "gi"), t("axc"));
        assert_eq!(r("2024-05", "(\\d+)-(\\d+)", "\\2/\\1", ""), t("05/2024"));
        assert_eq!(r("a$b", "\\$", "$", "g"), t("a$b"));
    }

    #[test]
    fn texto_como_pg() {
        assert_eq!(f_btrim(&[t("  x  ")]).unwrap(), t("x"));
        assert_eq!(f_btrim(&[t("xxaxx"), t("x")]).unwrap(), t("a"));
        assert_eq!(f_left(&[t("ñandú"), V::Entero(2)]).unwrap(), t("ña"));
        assert_eq!(f_left(&[t("abcd"), V::Entero(-1)]).unwrap(), t("abc"));
        assert_eq!(f_right(&[t("abcd"), V::Entero(2)]).unwrap(), t("cd"));
        assert_eq!(f_strpos(&[t("ñab"), t("b")]).unwrap(), V::Entero(3));
        assert_eq!(f_lpad(&[t("7"), V::Entero(3), t("0")]).unwrap(), t("007"));
        assert_eq!(f_split_part(&[t("a/b/c"), t("/"), V::Entero(2)]).unwrap(), t("b"));
        assert_eq!(f_split_part(&[t("a/b/c"), t("/"), V::Entero(-1)]).unwrap(), t("c"));
    }

    #[test]
    fn fechas_y_agregados() {
        assert_eq!(f_to_char(&[t("2026-03-09"), t("DD/MM/YYYY")]).unwrap(), t("09/03/2026"));
        assert_eq!(f_to_char(&[t("2026-03-09"), t("YYYY-MM-DD HH24:MI:SS")]).unwrap(), t("2026-03-09 00:00:00"));
        assert_eq!(f_make_date(&[V::Entero(2024), V::Entero(2), V::Entero(29)]).unwrap(), t("2024-02-29"));
        assert!(f_make_date(&[V::Entero(2023), V::Entero(2), V::Entero(29)]).is_err());
        assert!(f_make_date(&[V::Entero(2024), V::Entero(0), V::Entero(1)]).is_err());
        assert!(f_make_date(&[V::Entero(2024), V::Entero(-1), V::Entero(1)]).is_err());
        assert_eq!(f_make_date(&[V::Entero(2024), V::Nulo, V::Entero(1)]).unwrap(), V::Nulo);
        assert_eq!(mes_numero(" febrero\r\n "), Some(2));
        assert_eq!(mes_numero("09"), Some(9));
        assert_eq!(mes_numero("SETIEMBRE"), Some(9));
        let u = uuid::Uuid::now_v7();
        assert_eq!(
            final_array_agg(vec![V::Blob(u.as_bytes().to_vec()), t("x"), V::Entero(3)]).unwrap(),
            V::Texto(format!("[\"{u}\",\"x\",3]"))
        );
        assert_eq!(final_array_agg(vec![]).unwrap(), V::Nulo);
        assert_eq!(final_bool_or(vec![V::Nulo, V::Entero(0), V::Entero(1)]).unwrap(), V::Entero(1));
        assert_eq!(final_bool_and(vec![V::Entero(1), V::Entero(0)]).unwrap(), V::Entero(0));
        assert_eq!(final_bool_or(vec![V::Nulo]).unwrap(), V::Nulo);
        match f_uuidv7(&[]).unwrap() {
            V::Blob(b) => assert_eq!(uuid::Uuid::from_slice(&b).unwrap().get_version_num(), 7),
            otro => panic!("{otro:?}"),
        }
    }

    #[test]
    fn greatest_ignora_nulos() {
        assert_eq!(f_greatest(&[V::Nulo, V::Entero(3), V::Real(2.5)]).unwrap(), V::Entero(3));
        assert_eq!(f_least(&[t("2026-01-02"), t("2025-12-31"), V::Nulo]).unwrap(), t("2025-12-31"));
        assert_eq!(f_least(&[V::Nulo, V::Nulo]).unwrap(), V::Nulo);
    }

    fn d(s: &str) -> chrono::NaiveDate {
        chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    fn tramo() -> TramoTope {
        TramoTope {
            dias_obra: Some(10),
            dias: Some(31),
            con_obra: true,
            mes: Some("ENERO".into()),
            anio: Some(2025),
            con_empleado: true,
            ..Default::default()
        }
    }

    #[test]
    fn tope_sin_problemas_es_nulo() {
        assert_eq!(observacion_tope_obra(&tramo()), None);
        // Sin obra solo se revisan los límites básicos.
        let sin_obra = TramoTope { con_obra: false, dias_obra: Some(40), ..tramo() };
        assert_eq!(
            observacion_tope_obra(&sin_obra).as_deref(),
            Some("Los días de obra (40) exceden el tope mensual de 31 días.")
        );
    }

    #[test]
    fn tope_obra_fuera_del_mes() {
        let t = TramoTope { obra_ini: Some(d("2025-02-01")), obra_fin: Some(d("2025-03-31")), ..tramo() };
        assert_eq!(
            observacion_tope_obra(&t).as_deref(),
            Some(
                "La obra no tiene vigencia en el periodo ENERO/2025. | Fechas de obra no coinciden con periodos activos \
                 del trabajador en ENERO/2025 (vigencia: 0 días). | Días de obra (10) exceden los días de vigencia de \
                 obra (0)."
            )
        );
    }

    #[test]
    fn tope_con_movimientos_alta_y_baja() {
        // Alta el 10 y baja el 14 (5 días), reingreso el 20 hasta fin de mes (12 días): 17 días activos.
        let mut t = tramo();
        t.movimientos = vec![(false, d("2025-01-20")), (true, d("2025-01-14")), (false, d("2025-01-10"))];
        t.dias_obra = Some(17);
        assert_eq!(observacion_tope_obra(&t), None);
        t.dias_obra = Some(18);
        assert_eq!(
            observacion_tope_obra(&t).as_deref(),
            Some("Días de obra (18) exceden los días de vigencia de obra (17).")
        );
        // Primera la baja: activo desde el inicio del mes hasta la baja (día 5 → 5 días).
        t.movimientos = vec![(true, d("2025-01-05"))];
        t.dias_obra = Some(5);
        assert_eq!(observacion_tope_obra(&t), None);
        // La obra empieza el 3: solo 3 días coinciden.
        t.obra_ini = Some(d("2025-01-03"));
        assert_eq!(
            observacion_tope_obra(&t).as_deref(),
            Some("Días de obra (5) exceden los días de vigencia de obra (3).")
        );
    }

    #[test]
    fn tope_suma_de_obras_y_obra_repetida() {
        let t = TramoTope { dias: Some(20), otros_dias: 15, repetidas: vec!["O1".into()], ..tramo() };
        assert_eq!(
            observacion_tope_obra(&t).as_deref(),
            Some(
                "La suma de días de obra (15 + 10) supera los días de cédula del empleado (20). | El trabajador ya se \
                 encuentra vinculado a la obra O1 en este periodo."
            )
        );
    }

    #[test]
    fn tope_desde_sql_lee_json_y_fechas() {
        let r = f_validar_tope_obra(&[
            V::Entero(20),
            V::Entero(31),
            V::Entero(1),
            t("2025-01-01"),
            V::Nulo,
            t("ENERO"),
            V::Entero(2025),
            V::Entero(1),
            t(r#"[[1,"2025-01-10"]]"#),
            V::Entero(0),
            t("[]"),
        ])
        .unwrap();
        assert_eq!(r, t("Días de obra (20) exceden los días de vigencia de obra (10)."));
    }
}
