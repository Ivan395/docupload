//! Propuesta de salario diario integrado (SDI): fijar un valor o sumar una cantidad al cotizado.
//!
//! Se captura y se guarda como texto: `350.00` fija el SDI y `+100.00` suma 100 al SDI cotizado
//! de cada persona en cada mes. Los textos guardados por versiones anteriores siguen siendo válidos.

use std::collections::{BTreeMap, HashMap};

use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};

/// Cómo se propone el SDI de una persona (o el general de la revisión).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum PropuestaSdi {
    #[default]
    Ninguna,
    /// El SDI queda en este valor, sin importar el cotizado.
    Fijo(Decimal),
    /// Se suma esta cantidad al SDI cotizado de cada mes.
    Aumento(Decimal),
}

fn r2(v: Decimal) -> Decimal {
    v.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

impl PropuestaSdi {
    pub fn es_ninguna(self) -> bool {
        self == Self::Ninguna
    }

    /// SDI propuesto para un SDI cotizado; `None` si no hay propuesta o si falta el cotizado al que se suma.
    pub fn para(self, cotizado: Decimal) -> Option<Decimal> {
        match self {
            Self::Ninguna => None,
            Self::Fijo(v) => Some(r2(v)),
            Self::Aumento(a) => (cotizado > Decimal::ZERO).then(|| r2(r2(cotizado) + a)),
        }
    }

    /// Igual que [`Self::para`] para los cálculos en `f64` del papel de trabajo (`0.0` = sin propuesta).
    pub fn para_f64(self, cotizado: f64) -> f64 {
        self.para(crate::db::prorrateo::decimal_desde_f64(cotizado))
            .and_then(|v| v.to_f64())
            .unwrap_or(0.0)
    }
}

/// Interpreta el texto capturado. Vacío, `+` solo o cero equivalen a no proponer nada.
pub fn parsear(texto: &str) -> Result<PropuestaSdi, String> {
    let limpio = texto.replace(['$', ',', ' '], "");
    let (suma, monto) = match limpio.strip_prefix('+') {
        Some(resto) => (true, resto),
        None => (false, limpio.as_str()),
    };
    if monto.is_empty() {
        return Ok(PropuestaSdi::Ninguna);
    }
    if monto.starts_with('-') && monto[1..].parse::<Decimal>().is_ok() {
        return Err(if suma {
            "La cantidad que se suma no puede ser negativa.".to_string()
        } else {
            "El salario diario integrado no puede ser negativo.".to_string()
        });
    }
    let valido = monto.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    let Some(v) = valido.then(|| monto.parse::<Decimal>().ok()).flatten().map(r2) else {
        return Err("Formato inválido: escribe un número, por ejemplo 350 o 350.50.".to_string());
    };
    Ok(if v == Decimal::ZERO {
        PropuestaSdi::Ninguna
    } else if suma {
        PropuestaSdi::Aumento(v)
    } else {
        PropuestaSdi::Fijo(v)
    })
}

/// Une el modo elegido en pantalla con la cantidad escrita: `(true, "100")` → `+100`.
pub fn componer(sumar: bool, monto: &str) -> String {
    let m = monto.trim().trim_start_matches('+').trim_start();
    if sumar {
        format!("+{m}")
    } else {
        m.to_string()
    }
}

/// Separa el texto guardado en `(sumar, cantidad)` para mostrarlo en pantalla.
pub fn separar(texto: &str) -> (bool, String) {
    let t = texto.trim();
    match t.strip_prefix('+') {
        Some(resto) => (true, resto.trim().to_string()),
        None => (false, t.to_string()),
    }
}

/// Clave de una persona: los 11 dígitos del NSS o, si no los tiene, el texto tal cual.
pub fn clave_nss(nss: &str) -> String {
    let digitos: String = nss.chars().filter(|c| c.is_ascii_digit()).collect();
    if digitos.len() == 11 {
        digitos
    } else {
        nss.trim().to_string()
    }
}

/// Interpreta el mapa guardado NSS → propuesta; ignora vacíos, ceros e inválidos.
pub fn parsear_por_persona(mapa: &BTreeMap<String, String>) -> HashMap<String, PropuestaSdi> {
    mapa.iter()
        .filter_map(|(nss, texto)| {
            let p = parsear(texto).ok().filter(|p| !p.es_ninguna())?;
            let clave = clave_nss(nss);
            (!clave.is_empty()).then_some((clave, p))
        })
        .collect()
}

/// Propuesta que le toca a una persona: la propia si existe; si no, la general.
pub fn de_persona(
    nss: &str,
    general: PropuestaSdi,
    por_persona: &HashMap<String, PropuestaSdi>,
) -> PropuestaSdi {
    por_persona
        .get(&clave_nss(nss))
        .copied()
        .filter(|p| !p.es_ninguna())
        .unwrap_or(general)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(v: &str) -> Decimal {
        v.parse().unwrap()
    }

    #[test]
    fn sumar_cien_al_sdi_cotizado() {
        let p = parsear("+100.00").unwrap();
        assert_eq!(p, PropuestaSdi::Aumento(d("100")));
        assert_eq!(p.para(d("257.37")), Some(d("357.37")));
        assert_eq!(p.para(Decimal::ZERO), None);
        assert!((p.para_f64(257.37) - 357.37).abs() < 1e-9);
    }

    #[test]
    fn texto_sin_signo_fija_el_sdi() {
        assert_eq!(parsear("$1,250.50").unwrap().para(d("257.37")), Some(d("1250.50")));
        for vacio in ["", "  ", "+", "0", "+0.00", "$"] {
            assert!(parsear(vacio).unwrap().es_ninguna(), "{vacio:?}");
        }
    }

    #[test]
    fn rechaza_negativos_y_textos() {
        for malo in ["-10", "+-10", "abc", "+abc", "++5", "1e3", "12.3.4"] {
            assert!(parsear(malo).is_err(), "{malo:?}");
        }
    }

    #[test]
    fn componer_y_separar_son_inversas() {
        assert_eq!(componer(true, " 100 "), "+100");
        assert_eq!(componer(true, "+100"), "+100");
        assert_eq!(componer(false, "+350"), "350");
        assert_eq!(separar("+100.00"), (true, "100.00".into()));
        assert_eq!(separar("350"), (false, "350".into()));
    }

    #[test]
    fn la_propuesta_propia_gana_a_la_general() {
        let mapa = BTreeMap::from([
            ("10-00-00-0001-1".to_string(), "+50".to_string()),
            ("10000000022".to_string(), "400".to_string()),
            ("10000000033".to_string(), "abc".to_string()),
        ]);
        let m = parsear_por_persona(&mapa);
        let general = PropuestaSdi::Aumento(d("100"));
        assert_eq!(de_persona("10000000011", general, &m), PropuestaSdi::Aumento(d("50")));
        assert_eq!(de_persona("10000000022", general, &m), PropuestaSdi::Fijo(d("400")));
        assert_eq!(de_persona("10000000033", general, &m), general);
    }
}
