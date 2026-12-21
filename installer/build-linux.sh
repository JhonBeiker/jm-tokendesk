#!/usr/bin/env bash
set -euo pipefail

# Compila y empaqueta jm-tokendesk para Linux como paquete .deb (Debian/Ubuntu)
# y archivo portable .tar.gz (todas las distribuciones).
# Uso:
#   ./installer/build-linux.sh [--skip-cargo-build] [--binary PATH]

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
CARGO_TOML="$REPO_ROOT/Cargo.toml"
DESKTOP_FILE="$SCRIPT_DIR/linux/jm-tokendesk.desktop"
LOGO_PNG="$REPO_ROOT/assets/logo.png"

APP_NAME="jm-tokendesk"
SKIP_CARGO_BUILD=0
CUSTOM_BINARY=""

usage() {
    cat <<EOF
Uso: $0 [opciones]

Opciones:
  --skip-cargo-build  Omite cargo build y usa binario existente
  --binary <ruta>     Ruta explícita al binario compilado (implica --skip-cargo-build)
  -h, --help          Muestra esta ayuda
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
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

if [[ "$(uname -s)" != "Linux" ]]; then
    echo "Error: este script debe ejecutarse en Linux." >&2
    exit 1
fi

# Extraer versión desde Cargo.toml
APP_VERSION="$(sed -nE 's/^version[[:space:]]*=[[:space:]]*"([^"]+)"/\1/p' "$CARGO_TOML" | head -n 1)"
if [[ -z "$APP_VERSION" ]]; then
    echo "Error: no se pudo leer la versión desde $CARGO_TOML" >&2
    exit 1
fi

HOST_ARCH="$(uname -m)"
case "$HOST_ARCH" in
    x86_64)
        DEB_ARCH="amd64"
        TAR_ARCH="x86_64"
        ;;
    aarch64|arm64)
        DEB_ARCH="arm64"
        TAR_ARCH="aarch64"
        ;;
    *)
        DEB_ARCH="$HOST_ARCH"
        TAR_ARCH="$HOST_ARCH"
        ;;
esac

echo "==> Preparando paquetes Linux para $APP_NAME v$APP_VERSION ($TAR_ARCH / $DEB_ARCH)"

# 1. Compilar binario release
if [[ -n "$CUSTOM_BINARY" ]]; then
    BINARY_PATH="$CUSTOM_BINARY"
else
    if [[ "$SKIP_CARGO_BUILD" -eq 0 ]]; then
        echo "==> Compilando binario release (cargo build --release)..."
        (cd "$REPO_ROOT" && cargo build --release)
    fi
    BINARY_PATH="$REPO_ROOT/target/release/$APP_NAME"
fi

if [[ ! -f "$BINARY_PATH" ]]; then
    echo "Error: no se encontró el binario en $BINARY_PATH" >&2
    exit 1
fi

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/${APP_NAME}-linux-XXXXXX")"
cleanup() {
    rm -rf "$WORK_DIR"
}
trap cleanup EXIT

DIST_DIR="$REPO_ROOT/dist"
mkdir -p "$DIST_DIR"

# 2. Construir paquete .deb (si dpkg-deb está disponible)
if command -v dpkg-deb >/dev/null 2>&1; then
    DEB_ROOT="$WORK_DIR/deb-pkg"
    mkdir -p \
        "$DEB_ROOT/DEBIAN" \
        "$DEB_ROOT/usr/bin" \
        "$DEB_ROOT/usr/share/applications" \
        "$DEB_ROOT/usr/share/icons/hicolor/256x256/apps" \
        "$DEB_ROOT/usr/share/$APP_NAME" \
        "$DEB_ROOT/usr/share/doc/$APP_NAME"

    install -m 0755 "$BINARY_PATH" "$DEB_ROOT/usr/bin/$APP_NAME"
    install -m 0644 "$DESKTOP_FILE" "$DEB_ROOT/usr/share/applications/${APP_NAME}.desktop"
    install -m 0644 "$LOGO_PNG" "$DEB_ROOT/usr/share/icons/hicolor/256x256/apps/${APP_NAME}.png"
    install -m 0644 "$REPO_ROOT/config.example.toml" "$DEB_ROOT/usr/share/$APP_NAME/config.example.toml"
    install -m 0644 "$REPO_ROOT/LICENSE" "$DEB_ROOT/usr/share/doc/$APP_NAME/LICENSE"
    install -m 0644 "$REPO_ROOT/README.md" "$DEB_ROOT/usr/share/doc/$APP_NAME/README.md"

    INSTALLED_SIZE="$(du -sk "$DEB_ROOT/usr" | awk '{print $1}')"
    cat > "$DEB_ROOT/DEBIAN/control" <<EOF
Package: ${APP_NAME}
Version: ${APP_VERSION}
Section: utils
Priority: optional
Architecture: ${DEB_ARCH}
Installed-Size: ${INSTALLED_SIZE}
Maintainer: JMCODE <https://github.com/JhonBeiker/jm-tokendesk>
Depends: libc6, libgl1 | libgl1-mesa-glx, libx11-6, libxcb1, libxkbcommon0
Description: Widget flotante de escritorio para monitorear consumo de tokens de IA
 Monitor ligero en Rust que muestra en tiempo real tu cuota y consumo diario
 de tokens de IA (Claude Code, Codex, Gemini CLI, Antigravity, Cursor,
 OpenAI y Anthropic) con historial SQLite local.
EOF

    DEB_PATH="$DIST_DIR/${APP_NAME}-${APP_VERSION}-linux-${DEB_ARCH}.deb"
    rm -f "$DEB_PATH"
    echo "==> Generando paquete .deb en $DEB_PATH..."
    dpkg-deb --build --root-owner-group "$DEB_ROOT" "$DEB_PATH" >/dev/null

    DEB_SIZE="$(du -h "$DEB_PATH" | awk '{print $1}')"
    echo "==> Paquete .deb generado: $DEB_PATH ($DEB_SIZE)"
else
    echo "Aviso: dpkg-deb no disponible; omitiendo paquete .deb." >&2
fi

# 3. Construir archivo portable .tar.gz con instalador local de usuario
TAR_DIR_NAME="${APP_NAME}-${APP_VERSION}-linux-${TAR_ARCH}"
TAR_STAGE="$WORK_DIR/$TAR_DIR_NAME"
mkdir -p "$TAR_STAGE"

install -m 0755 "$BINARY_PATH" "$TAR_STAGE/$APP_NAME"
install -m 0644 "$DESKTOP_FILE" "$TAR_STAGE/${APP_NAME}.desktop"
install -m 0644 "$LOGO_PNG" "$TAR_STAGE/${APP_NAME}.png"
install -m 0644 "$REPO_ROOT/config.example.toml" "$TAR_STAGE/config.example.toml"
install -m 0644 "$REPO_ROOT/LICENSE" "$TAR_STAGE/LICENSE"
install -m 0644 "$REPO_ROOT/README.md" "$TAR_STAGE/README.md"

cat > "$TAR_STAGE/install.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_DIR="${HOME}/.local/bin"
SHARE_DIR="${HOME}/.local/share"
CFG_DIR="${XDG_CONFIG_HOME:-${HOME}/.config}/jm-tokendesk"

mkdir -p "$BIN_DIR" "$SHARE_DIR/applications" "$SHARE_DIR/icons/hicolor/256x256/apps" "$SHARE_DIR/jm-tokendesk" "$CFG_DIR"

install -m 0755 "$DIR/jm-tokendesk" "$BIN_DIR/jm-tokendesk"
install -m 0644 "$DIR/jm-tokendesk.png" "$SHARE_DIR/icons/hicolor/256x256/apps/jm-tokendesk.png"
install -m 0644 "$DIR/config.example.toml" "$SHARE_DIR/jm-tokendesk/config.example.toml"
sed "s|^Exec=.*|Exec=${BIN_DIR}/jm-tokendesk|" "$DIR/jm-tokendesk.desktop" > "$SHARE_DIR/applications/jm-tokendesk.desktop"

if [[ ! -f "$CFG_DIR/config.toml" ]]; then
    cp "$DIR/config.example.toml" "$CFG_DIR/config.toml"
fi

echo "jm-tokendesk instalado en ${BIN_DIR}/jm-tokendesk"
echo "Configuración en ${CFG_DIR}/config.toml"
EOF
chmod +x "$TAR_STAGE/install.sh"

TAR_PATH="$DIST_DIR/${TAR_DIR_NAME}.tar.gz"
rm -f "$TAR_PATH"
echo "==> Generando paquete portable .tar.gz en $TAR_PATH..."
tar -C "$WORK_DIR" -czf "$TAR_PATH" "$TAR_DIR_NAME"

TAR_SIZE="$(du -h "$TAR_PATH" | awk '{print $1}')"
echo "==> Paquete .tar.gz generado: $TAR_PATH ($TAR_SIZE)"
