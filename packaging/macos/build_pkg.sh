#!/usr/bin/env bash
# DocUpload (macOS): instalador .pkg (D18). Además de copiar DocUpload.app a /Applications, el .pkg crea las
# carpetas de máquina, registra la sincronización cada 5 minutos (LaunchDaemon) e instala NordVPN si falta.
# El .dmg sigue existiendo para el actualizador (solo reemplaza la app).
#
# Requiere el bundle que arma build_dmg.sh (target/macos_bundle/DocUpload.app, ya firmado).
# Variables opcionales: MACOS_INSTALLER_IDENTITY ("Developer ID Installer: ..."), y para notarizar
# APPLE_ID, APPLE_TEAM_ID y APPLE_APP_PASSWORD.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
VERSION="${VERSION:-$(grep -m1 '^version' "$PROJECT_ROOT/Cargo.toml" | cut -d'"' -f2)}"
APP="$PROJECT_ROOT/target/macos_bundle/DocUpload.app"
OUT_DIR="$PROJECT_ROOT/target/packages"
TRABAJO="$PROJECT_ROOT/target/macos_pkg"

if [[ "$OSTYPE" != "darwin"* ]]; then
    echo "==> [macOS pkg] Solo se puede construir en macOS (pkgbuild/productbuild)." >&2
    exit 1
fi
if [[ ! -d "$APP" ]]; then
    echo "==> [macOS pkg] ERROR: falta $APP; ejecuta primero packaging/macos/build_dmg.sh" >&2
    exit 1
fi

BIN_ARCHS=$(lipo -archs "$APP/Contents/MacOS/docu_ffacd")
if [[ "$BIN_ARCHS" == *arm64* && "$BIN_ARCHS" == *x86_64* ]]; then ARCH_LABEL="universal"; else ARCH_LABEL="${BIN_ARCHS// /-}"; fi
SALIDA="$OUT_DIR/DocuUpload-${VERSION}-macos-${ARCH_LABEL}.pkg"

rm -rf "$TRABAJO"
mkdir -p "$TRABAJO/raiz/Applications" "$TRABAJO/scripts" "$OUT_DIR"
ditto "$APP" "$TRABAJO/raiz/Applications/DocUpload.app"
install -m 755 "$SCRIPT_DIR/scripts/postinstall" "$TRABAJO/scripts/postinstall"
install -m 755 "$SCRIPT_DIR/scripts/instalar-dependencias.sh" "$TRABAJO/scripts/instalar-dependencias.sh"
install -m 644 "$SCRIPT_DIR/com.docuffacd.sync.plist" "$TRABAJO/scripts/com.docuffacd.sync.plist"

# La app siempre va a /Applications: sin esto, Installer "actualiza" cualquier copia que encuentre en otra carpeta.
pkgbuild --analyze --root "$TRABAJO/raiz" "$TRABAJO/componentes.plist"
plutil -replace 0.BundleIsRelocatable -bool NO "$TRABAJO/componentes.plist"

echo "==> [macOS pkg] pkgbuild..."
pkgbuild --root "$TRABAJO/raiz" \
    --component-plist "$TRABAJO/componentes.plist" \
    --scripts "$TRABAJO/scripts" \
    --identifier com.docuffacd.docupload \
    --version "$VERSION" \
    --install-location / \
    "$TRABAJO/DocUpload-componente.pkg"

echo "==> [macOS pkg] productbuild..."
FIRMA=()
if [[ -n "${MACOS_INSTALLER_IDENTITY:-}" ]]; then
    FIRMA=(--sign "$MACOS_INSTALLER_IDENTITY" --timestamp)
else
    echo "==> [macOS pkg] AVISO: MACOS_INSTALLER_IDENTITY no definido; el .pkg queda sin firmar (Gatekeeper pedirá abrirlo con clic derecho)."
fi
rm -f "$SALIDA"
productbuild --package "$TRABAJO/DocUpload-componente.pkg" ${FIRMA[@]+"${FIRMA[@]}"} "$SALIDA"

if [[ -n "${MACOS_INSTALLER_IDENTITY:-}" && -n "${APPLE_ID:-}" && -n "${APPLE_TEAM_ID:-}" && -n "${APPLE_APP_PASSWORD:-}" ]]; then
    echo "==> [macOS pkg] Notarizando..."
    xcrun notarytool submit "$SALIDA" --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" --password "$APPLE_APP_PASSWORD" --wait
    xcrun stapler staple "$SALIDA"
fi

echo "==> [macOS pkg] Listo:"
ls -lh "$SALIDA"
