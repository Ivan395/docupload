//! Pruebas de integración de catálogos (banderas de nóminas y cédulas en clientes y registros patronales).
//!
//! Usa una base SQLite cifrada temporal aislada y datos ficticios.

use chrono::NaiveDate;
use uuid::Uuid;

use crate::db::catalogos::{fetch_clientes, fetch_registros_patronales_by_cliente};
use crate::db::local::pruebas::conectar;

#[test]
fn banderas_nominas_y_cedulas_en_cliente_y_registro_patronal() {
    let mut c = conectar();

    let id_cli_a: Uuid = c
        .query_one(
            "INSERT INTO clientes (nombre, rfc) VALUES ('CLIENTE PRUEBA ALFA', 'CPA010101AA1') RETURNING id",
            &[],
        )
        .expect("crear cliente A")
        .get(0);
    let id_cli_b: Uuid = c
        .query_one(
            "INSERT INTO clientes (nombre, rfc) VALUES ('CLIENTE PRUEBA BETA', 'CPB010101BB2') RETURNING id",
            &[],
        )
        .expect("crear cliente B")
        .get(0);

    let id_rp_a: Uuid = c
        .query_one(
            "INSERT INTO registros_patronales (id_cliente, registro) VALUES ($1, 'A0100000011') RETURNING id",
            &[&id_cli_a],
        )
        .expect("crear RP A")
        .get(0);
    let id_rp_b: Uuid = c
        .query_one(
            "INSERT INTO registros_patronales (id_cliente, registro) VALUES ($1, 'B0200000022') RETURNING id",
            &[&id_cli_b],
        )
        .expect("crear RP B")
        .get(0);

    let id_emp_a: Uuid = c
        .query_one(
            "INSERT INTO empleados (id_cliente, nombre, nss) VALUES ($1, 'TRABAJADOR FICTICIO UNO', '12345678903') RETURNING id",
            &[&id_cli_a],
        )
        .expect("crear empleado A")
        .get(0);

    // 1. Solo una revisión en RP A -> ninguna bandera encendida.
    let id_rev_a: Uuid = c
        .query_one(
            "INSERT INTO revisiones (id_registro_patronal, nombre) VALUES ($1, 'REV PRUEBA 01') RETURNING id",
            &[&id_rp_a],
        )
        .expect("crear revisión A")
        .get(0);

    let comprobar = |c: &mut crate::db::local::Client, esp_nom: bool, esp_ced: bool| {
        let clientes = fetch_clientes(c).expect("fetch_clientes");
        let cli_a = clientes.iter().find(|x| x.id == id_cli_a.to_string()).expect("cliente A");
        let cli_b = clientes.iter().find(|x| x.id == id_cli_b.to_string()).expect("cliente B");
        assert_eq!((cli_a.tiene_nominas, cli_a.tiene_cedulas), (esp_nom, esp_ced), "cliente A");
        assert_eq!((cli_b.tiene_nominas, cli_b.tiene_cedulas), (false, false), "cliente B sin datos");

        let rps_a = fetch_registros_patronales_by_cliente(c, &id_cli_a.to_string()).expect("fetch RP A");
        let rp_a = rps_a.iter().find(|x| x.id == id_rp_a.to_string()).expect("RP A");
        assert_eq!((rp_a.tiene_nominas, rp_a.tiene_cedulas), (esp_nom, esp_ced), "RP A");

        let rps_b = fetch_registros_patronales_by_cliente(c, &id_cli_b.to_string()).expect("fetch RP B");
        let rp_b = rps_b.iter().find(|x| x.id == id_rp_b.to_string()).expect("RP B");
        assert_eq!((rp_b.tiene_nominas, rp_b.tiene_cedulas), (false, false), "RP B sin datos");
    };

    comprobar(&mut c, false, false);

    // 2. Insertar una liquidación -> solo cédulas.
    c.execute(
        "INSERT INTO liquidaciones
            (id_registro_patronal, id_empleado, mes_periodo, mes_periodo_int, anio_periodo, nombre_archivo)
         VALUES ($1, $2, 'ENERO', 1, 2026, 'CEDULA_PRUEBA.pdf')",
        &[&id_rp_a, &id_emp_a],
    )
    .expect("insertar liquidación");

    comprobar(&mut c, false, true);

    // 3. Insertar una nómina -> ambas banderas encendidas.
    let id_cfdi: Uuid = c
        .query_one("INSERT INTO cfdis DEFAULT VALUES RETURNING id", &[])
        .expect("crear cfdi")
        .get(0);
    let fecha_ini = NaiveDate::from_ymd_opt(2026, 1, 1).expect("fecha ini");
    let fecha_fin = NaiveDate::from_ymd_opt(2026, 1, 15).expect("fecha fin");
    c.execute(
        "INSERT INTO nominas
            (id_cfdi, id_registro_patronal, id_revision, id_empleado,
             fecha_pago, fecha_inicial_pago, fecha_final_pago, num_dias_pagados, total_sueldos)
         VALUES ($1, $2, $3, $4, $5, $6, $5, 15.0, 4500.0)",
        &[&id_cfdi, &id_rp_a, &id_rev_a, &id_emp_a, &fecha_fin, &fecha_ini],
    )
    .expect("insertar nómina");

    comprobar(&mut c, true, true);
}
