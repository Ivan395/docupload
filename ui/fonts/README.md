# Fuentes embebidas

Noto Sans y Noto Sans Mono (familias Noto Sans / Noto Sans Mono) bajo licencia SIL OFL 1.1; ver `OFL.txt`.
Se embeben en tiempo de compilación para que Windows, macOS y Linux rendericen el mismo texto con las mismas métricas.

`NotoSansSymbols2-Simbolos.ttf`, `NotoSansSymbols-Simbolos.ttf` y `NotoSansMath-Simbolos.ttf` son subconjuntos (misma licencia OFL) con solo los
símbolos que la interfaz usa y que Noto Sans no trae (✕ ✓ ☐ ★ ☰ ⟳ ✏ 🗑 ⚖ ⚙ 🏛, flechas…). No se importan en `.slint`:
`src/fuentes_simbolos.rs` los registra como respaldo con `SLINT_FONT_PATH`, porque en Windows el respaldo del
sistema (Segoe UI) no los tiene y salían como cuadros vacíos. Para agregar un símbolo, regenera el subconjunto con
`pyftsubset` (fontTools) desde las fuentes Noto originales y agrégalo a la prueba de `fuentes_simbolos.rs`.
