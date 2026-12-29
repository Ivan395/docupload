# Copia de rapidocr-core 0.3.1

Origen: https://crates.io/crates/rapidocr-core (licencia Apache-2.0, ver `LICENSE`).

Cambios de DocuUpload: característica `webgpu`, `ExecutionProvider::WebGpu`,
`OcrRuntime::register_webgpu` y `OcrRuntime::has_gpu`. Permiten usar la GPU integrada o
dedicada con el complemento oficial de ONNX Runtime. La versión publicada solo ofrece
DirectML en Windows. Se puede quitar esta copia cuando la versión oficial lo incluya.

- Dos pruebas (`db_postprocess_tracks_python_fixture_count_and_geometry` y `e2e_fixtures_record_source_provenance`) quedan omitidas: usan muestras del repositorio original que el paquete publicado no incluye.
