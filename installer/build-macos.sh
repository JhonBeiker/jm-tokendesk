#!/usr/bin/env bash
set -euo pipefail

# Empaqueta jm-tokendesk como bundle .app y genera instalador .dmg para macOS.
# Uso:
#   ./installer/build-macos.sh [--arch native|arm64|x64|universal] [--skip-cargo-build] [--binary PATH]

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
CARGO_TOML="$REPO_ROOT/Cargo.toml"
PLIST_TEMPLATE="$SCRIPT_DIR/macos/Info.plist.template"
LOGO_PNG="$REPO_ROOT/assets/logo.png"

APP_NAME="jm-tokendesk"
ARCH_MODE="native"
SKIP_CARGO_BUILD=0
CUSTOM_BINARY=""

usage() {
    cat <<EOF
Uso: $0 [opciones]

Opciones:
  --arch <modo>       Arquitectura: native (default), arm64, x64, universal
  --skip-cargo-build  Omite cargo build y usa binario existente
  --binary <ruta>     Ruta explícita al binario compilado (implica --skip-cargo-build)
  -h, --help          Muestra esta ayuda
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --arch)
            ARCH_MODE="${2:-}"
            shift 2
            ;;
        --skip-cargo-build)
            SKIP_CARGO_BUILD=1
            shift
            ;;
        --binary)
            CUSTOM_BINARY="${2:-}"
            SKIP_CARGO_BUILD=1
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Error: opción desconocida '$1'" >&2
            usage >&2
            exit 1
            ;;
    esac
done

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "Error: este script debe ejecutarse en macOS (requiere sips, iconutil, lipo, codesign y hdiutil)." >&2
    exit 1
fi

# Extraer versión desde Cargo.toml
APP_VERSION="$(sed -nE 's/^version[[:space:]]*=[[:space:]]*"([^"]+)"/\1/p' "$CARGO_TOML" | head -n 1)"
if [[ -z "$APP_VERSION" ]]; then
    echo "Error: no se pudo leer la versión desde $CARGO_TOML" >&2
    exit 1
fi

echo "==> Preparando instalador macOS para $APP_NAME v$APP_VERSION (modo: $ARCH_MODE)"

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/${APP_NAME}-macos-XXXXXX")"
cleanup() {
    rm -rf "$WORK_DIR"
}
trap cleanup EXIT

# 1. Compilar binario(s) release
BINARY_PATH=""
ARCH_LABEL=""

if [[ -n "$CUSTOM_BINARY" ]]; then
    BINARY_PATH="$CUSTOM_BINARY"
    ARCH_LABEL="$ARCH_MODE"
else
    case "$ARCH_MODE" in
        native)
            HOST_ARCH="$(uname -m)"
            if [[ "$HOST_ARCH" == "arm64" ]]; then
                ARCH_LABEL="arm64"
            else
                ARCH_LABEL="x64"
            fi
            if [[ "$SKIP_CARGO_BUILD" -eq 0 ]]; then
                echo "==> Compilando binario release nativo (cargo build --release)..."
                (cd "$REPO_ROOT" && cargo build --release)
            fi
            BINARY_PATH="$REPO_ROOT/target/release/$APP_NAME"
            ;;
        arm64)
            TARGET="aarch64-apple-darwin"
            ARCH_LABEL="arm64"
            if [[ "$SKIP_CARGO_BUILD" -eq 0 ]]; then
                echo "==> Compilando binario release para $TARGET..."
                (cd "$REPO_ROOT" && cargo build --release --target "$TARGET")
            fi
            BINARY_PATH="$REPO_ROOT/target/$TARGET/release/$APP_NAME"
            ;;
        x64)
            TARGET="x86_64-apple-darwin"
            ARCH_LABEL="x64"
            if [[ "$SKIP_CARGO_BUILD" -eq 0 ]]; then
                echo "==> Compilando binario release para $TARGET..."
                (cd "$REPO_ROOT" && cargo build --release --target "$TARGET")
            fi
            BINARY_PATH="$REPO_ROOT/target/$TARGET/release/$APP_NAME"
            ;;
        universal)
            ARCH_LABEL="universal"
            ARM_TARGET="aarch64-apple-darwin"
            X64_TARGET="x86_64-apple-darwin"
            if [[ "$SKIP_CARGO_BUILD" -eq 0 ]]; then
                echo "==> Compilando binario release para $ARM_TARGET..."
                (cd "$REPO_ROOT" && cargo build --release --target "$ARM_TARGET")
                echo "==> Compilando binario release para $X64_TARGET..."
                (cd "$REPO_ROOT" && cargo build --release --target "$X64_TARGET")
            fi
            ARM_BIN="$REPO_ROOT/target/$ARM_TARGET/release/$APP_NAME"
            X64_BIN="$REPO_ROOT/target/$X64_TARGET/release/$APP_NAME"
            if [[ ! -f "$ARM_BIN" || ! -f "$X64_BIN" ]]; then
                echo "Error: faltan binarios para crear el universal ($ARM_BIN / $X64_BIN)" >&2
                exit 1
            fi
            BINARY_PATH="$WORK_DIR/$APP_NAME"
            echo "==> Combinando binarios con lipo (universal arm64 + x86_64)..."
            lipo -create -output "$BINARY_PATH" "$ARM_BIN" "$X64_BIN"
            ;;
        *)
            echo "Error: modo --arch inválido '$ARCH_MODE' (usa native, arm64, x64 o universal)" >&2
            exit 1
            ;;
    esac
fi

if [[ ! -f "$BINARY_PATH" ]]; then
    echo "Error: no se encontró el binario en $BINARY_PATH" >&2
    exit 1
fi

# 2. Generar icono .icns desde assets/logo.png
ICNS_PATH="$WORK_DIR/${APP_NAME}.icns"
if [[ -f "$LOGO_PNG" ]]; then
    echo "==> Generando ícono ${APP_NAME}.icns desde assets/logo.png..."
    ICONSET_DIR="$WORK_DIR/${APP_NAME}.iconset"
    mkdir -p "$ICONSET_DIR"
    for size in 16 32 128 256 512; do
        sips -z "$size" "$size" "$LOGO_PNG" --out "$ICONSET_DIR/icon_${size}x${size}.png" >/dev/null
        double=$((size * 2))
        sips -z "$double" "$double" "$LOGO_PNG" --out "$ICONSET_DIR/icon_${size}x${size}@2x.png" >/dev/null
    done
    iconutil -c icns "$ICONSET_DIR" -o "$ICNS_PATH"
fi

# 3. Ensamblar bundle .app
STAGE_DIR="$WORK_DIR/dmg-stage"
APP_BUNDLE="$STAGE_DIR/${APP_NAME}.app"
mkdir -p "$APP_BUNDLE/Contents/MacOS" "$APP_BUNDLE/Contents/Resources"

cp "$BINARY_PATH" "$APP_BUNDLE/Contents/MacOS/$APP_NAME"
chmod +x "$APP_BUNDLE/Contents/MacOS/$APP_NAME"

sed "s/__VERSION__/${APP_VERSION}/g" "$PLIST_TEMPLATE" > "$APP_BUNDLE/Contents/Info.plist"

if [[ -f "$ICNS_PATH" ]]; then
    cp "$ICNS_PATH" "$APP_BUNDLE/Contents/Resources/${APP_NAME}.icns"
fi
cp "$REPO_ROOT/config.example.toml" "$APP_BUNDLE/Contents/Resources/config.example.toml"
cp "$REPO_ROOT/LICENSE" "$APP_BUNDLE/Contents/Resources/LICENSE"
cp "$REPO_ROOT/README.md" "$APP_BUNDLE/Contents/Resources/README.md"

# 4. Firmar bundle (Developer ID si APPLE_SIGNING_IDENTITY está definido; si no, firma ad-hoc)
SIGN_ID="${APPLE_SIGNING_IDENTITY:--}"
echo "==> Firmando bundle ${APP_NAME}.app (identidad: ${SIGN_ID})..."
if [[ "$SIGN_ID" == "-" ]]; then
    codesign --force --deep --sign - "$APP_BUNDLE"
else
    codesign --force --deep --options runtime --timestamp --sign "$SIGN_ID" "$APP_BUNDLE"
fi

# 5. Crear instalador .dmg con enlace a /Applications
ln -s /Applications "$STAGE_DIR/Applications"

DIST_DIR="$REPO_ROOT/dist"
mkdir -p "$DIST_DIR"
DMG_PATH="$DIST_DIR/${APP_NAME}-${APP_VERSION}-macos-${ARCH_LABEL}.dmg"
rm -f "$DMG_PATH"

echo "==> Generando imagen DMG en $DMG_PATH..."
hdiutil create \
    -volname "${APP_NAME} ${APP_VERSION}" \
    -srcfolder "$STAGE_DIR" \
    -ov \
    -format UDZO \
    "$DMG_PATH" >/dev/null

if [[ ! -f "$DMG_PATH" ]]; then
    echo "Error: no se generó el archivo DMG esperado en $DMG_PATH" >&2
    exit 1
fi

SIZE_MB="$(du -m "$DMG_PATH" | awk '{print $1}')"
echo "==> Instalador macOS generado correctamente:"
echo "    $DMG_PATH (~${SIZE_MB} MB)"
