//! Cálculo de días de vacaciones y factor de integración del salario base de cotización (LFT / LSS).
//!
//! Usa siempre el **año de servicio en curso** (`años cumplidos + 1`):
//! - Desde `2023-01-01` (reforma «Vacaciones Dignas»):
//!   año 1→12, 2→14, 3→16, 4→18, 5→20, 6–10→22, 11–15→24, 16–20→26, 21–25→28, 26–30→30,
//!   31–35→32 y +2 días por cada 5 años adicionales.
//! - Antes de `2023-01-01`:
//!   año 1→6, 2→8, 3→10, 4→12, 5–9→14, 10–14→16, 15–19→18, 20–24→20 y +2 días por cada 5 años
//!   adicionales.
//!
//! Factor de integración = `1 + (15 + días_vacaciones × 0.25) / 365`, redondeado a 8 decimales.

use chrono::{Datelike, NaiveDate};
use rust_decimal::{Decimal, RoundingStrategy};

/// Factor de integración mínimo de ley para el primer año a partir de 2023:
/// `1 + (15 + 12 × 0.25) / 365 = 1.04931507`.
pub const FACTOR_PRIMER_ANIO: Decimal = Decimal::from_parts(104931507, 0, 0, false, 8);

/// Años completos cumplidos entre `inicio` y `fecha`.
///
/// - Si `inicio` es posterior o igual a `fecha`, devuelve `0`.
/// - Maneja aniversarios del 29 de febrero sin pánico: en años no bisiestos se considera cumplido
///   a partir del 1 de marzo (`(2, 28) < (2, 29)` y `(3, 1) >= (2, 29)`).
pub fn anios_cumplidos(inicio: NaiveDate, fecha: NaiveDate) -> i64 {
    if fecha <= inicio {
        return 0;
    }
    let mut anios = i64::from(fecha.year() - inicio.year());
    if (fecha.month(), fecha.day()) < (inicio.month(), inicio.day()) {
        anios -= 1;
    }
    anios.max(0)
}

/// Año de servicio en curso (`años cumplidos + 1`). Si `inicio` es posterior a `fecha`, devuelve `1`.
pub fn anio_en_curso(inicio: NaiveDate, fecha: NaiveDate) -> i64 {
    anios_cumplidos(inicio, fecha) + 1
}

/// Días de vacaciones de ley para el `anio_en_curso` (1-based) vigente en `fecha`.
pub fn dias_vacaciones(anio_en_curso: i64, fecha: NaiveDate) -> i64 {
    let a = anio_en_curso.max(1);
    if fecha.year() >= 2023 {
        match a {
            1 => 12,
            2 => 14,
            3 => 16,
            4 => 18,
            5 => 20,
            _ => 22 + 2 * ((a - 6) / 5),
        }
    } else {
        match a {
            1 => 6,
            2 => 8,
            3 => 10,
            4 => 12,
            _ => 14 + 2 * ((a - 5) / 5),
        }
    }
}

/// Factor de integración a partir de los días de vacaciones, redondeado a 8 decimales.
pub fn factor_integracion_desde_dias(dias_vac: i64) -> Decimal {
    let prima_vacacional = Decimal::from(dias_vac.max(0)) * Decimal::new(25, 2);
    let factor = Decimal::ONE + (Decimal::from(15) + prima_vacacional) / Decimal::from(365);
    factor.round_dp_with_strategy(8, RoundingStrategy::MidpointAwayFromZero)
}

/// Factor de integración para un trabajador con fecha de ingreso `inicio` evaluado en `fecha`.
///
/// Si `inicio` es posterior a `fecha`, usa el primer año de servicio.
pub fn factor_integracion(inicio: NaiveDate, fecha: NaiveDate) -> Decimal {
    let dias = dias_vacaciones(anio_en_curso(inicio, fecha), fecha);
    factor_integracion_desde_dias(dias)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn d(a: i32, m: u32, dia: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(a, m, dia).unwrap()
    }

    #[test]
    fn tabla_vacaciones_desde_2023() {
        let f = d(2026, 6, 1);
        assert_eq!(dias_vacaciones(0, f), 12);
        assert_eq!(dias_vacaciones(1, f), 12);
        assert_eq!(dias_vacaciones(2, f), 14);
        assert_eq!(dias_vacaciones(3, f), 16);
        assert_eq!(dias_vacaciones(4, f), 18);
        assert_eq!(dias_vacaciones(5, f), 20);
        for a in 6..=10 {
            assert_eq!(dias_vacaciones(a, f), 22, "año {a}");
        }
        for a in 11..=15 {
            assert_eq!(dias_vacaciones(a, f), 24, "año {a}");
        }
        for a in 16..=20 {
            assert_eq!(dias_vacaciones(a, f), 26, "año {a}");
        }
        for a in 21..=25 {
            assert_eq!(dias_vacaciones(a, f), 28, "año {a}");
        }
        for a in 26..=30 {
            assert_eq!(dias_vacaciones(a, f), 30, "año {a}");
        }
        for a in 31..=35 {
            assert_eq!(dias_vacaciones(a, f), 32, "año {a}");
        }
        assert_eq!(dias_vacaciones(36, f), 34);
        assert_eq!(dias_vacaciones(40, f), 34);
        assert_eq!(dias_vacaciones(41, f), 36);
    }

    #[test]
    fn tabla_vacaciones_antes_de_2023() {
        let f = d(2022, 12, 31);
        assert_eq!(dias_vacaciones(1, f), 6);
        assert_eq!(dias_vacaciones(2, f), 8);
        assert_eq!(dias_vacaciones(3, f), 10);
        assert_eq!(dias_vacaciones(4, f), 12);
        for a in 5..=9 {
            assert_eq!(dias_vacaciones(a, f), 14, "año {a}");
        }
        for a in 10..=14 {
            assert_eq!(dias_vacaciones(a, f), 16, "año {a}");
        }
        for a in 15..=19 {
            assert_eq!(dias_vacaciones(a, f), 18, "año {a}");
        }
        for a in 20..=24 {
            assert_eq!(dias_vacaciones(a, f), 20, "año {a}");
        }
        assert_eq!(dias_vacaciones(25, f), 22);
        assert_eq!(dias_vacaciones(30, f), 24);
    }

    #[test]
    fn factor_comprobado_primer_anio_y_con_un_anio_cumplido() {
        let f_primer = factor_integracion(d(2025, 5, 1), d(2025, 10, 1));
        assert_eq!(f_primer, FACTOR_PRIMER_ANIO);
        assert_eq!(f_primer, Decimal::from_str("1.04931507").unwrap());

        let f_segundo = factor_integracion(d(2024, 5, 1), d(2025, 5, 1));
        assert_eq!(f_segundo, Decimal::from_str("1.05068493").unwrap());

        let salario = Decimal::from_str("278.80").unwrap();
        let sdi = (salario * f_segundo).round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero);
        assert_eq!(sdi, Decimal::from_str("292.93").unwrap());
    }

    #[test]
    fn un_dia_antes_y_en_el_aniversario() {
        let inicio = d(2024, 7, 15);
        // Un día antes del primer aniversario: sigue en el año 1 en curso (12 días)
        assert_eq!(anios_cumplidos(inicio, d(2025, 7, 14)), 0);
        assert_eq!(anio_en_curso(inicio, d(2025, 7, 14)), 1);
        assert_eq!(
            factor_integracion(inicio, d(2025, 7, 14)),
            Decimal::from_str("1.04931507").unwrap()
        );
        // El día del primer aniversario: inicia el año 2 en curso (14 días)
        assert_eq!(anios_cumplidos(inicio, d(2025, 7, 15)), 1);
        assert_eq!(anio_en_curso(inicio, d(2025, 7, 15)), 2);
        assert_eq!(
            factor_integracion(inicio, d(2025, 7, 15)),
            Decimal::from_str("1.05068493").unwrap()
        );
    }

    #[test]
    fn fecha_inicio_posterior_y_bisiesto_sin_panico() {
        // Fecha de inicio posterior a la evaluación -> primer año
        assert_eq!(anios_cumplidos(d(2026, 8, 1), d(2026, 3, 1)), 0);
        assert_eq!(
            factor_integracion(d(2026, 8, 1), d(2026, 3, 1)),
            Decimal::from_str("1.04931507").unwrap()
        );

        // Aniversario del 29 de febrero sin pánico
        let bisiesto = d(2024, 2, 29);
        assert_eq!(anios_cumplidos(bisiesto, d(2025, 2, 28)), 0);
        assert_eq!(anios_cumplidos(bisiesto, d(2025, 3, 1)), 1);
        assert_eq!(anios_cumplidos(bisiesto, d(2028, 2, 28)), 3);
        assert_eq!(anios_cumplidos(bisiesto, d(2028, 2, 29)), 4);
        assert_eq!(
            factor_integracion(bisiesto, d(2025, 2, 28)),
            Decimal::from_str("1.04931507").unwrap()
        );
        assert_eq!(
            factor_integracion(bisiesto, d(2025, 3, 1)),
            Decimal::from_str("1.05068493").unwrap()
        );
    }

    #[test]
    fn frontera_reforma_2023() {
        // Mismo año de servicio antes y el día de entrada en vigor
        assert_eq!(dias_vacaciones(1, d(2022, 12, 31)), 6);
        assert_eq!(dias_vacaciones(1, d(2023, 1, 1)), 12);
        assert_eq!(
            factor_integracion(d(2022, 6, 1), d(2022, 12, 31)),
            Decimal::from_str("1.04520548").unwrap()
        );
        assert_eq!(
            factor_integracion(d(2022, 6, 1), d(2023, 1, 1)),
            Decimal::from_str("1.04931507").unwrap()
        );
    }
}
