#!/bin/sh
set -eu

REPO="ferdzo/dbmng"
INSTALL_DIR="${DBMNG_INSTALL_DIR:-$HOME/.local/bin}"
VERSION="${DBMNG_VERSION:-latest}"
SKIP_VERIFY="${DBMNG_SKIP_VERIFY:-0}"

need_cmd() {
    if ! command -v "$1" >/dev/null 2>&1; then
        echo "error: required command '$1' not found in PATH" >&2
        exit 1
    fi
}

need_cmd curl
need_cmd tar

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
    Linux)  OS_TAG="linux" ;;
    Darwin) OS_TAG="macos" ;;
    *)
        echo "error: unsupported operating system: $OS" >&2
        exit 1
        ;;
esac

case "$ARCH" in
    x86_64|amd64) ARCH_TAG="x86_64" ;;
    arm64|aarch64) ARCH_TAG="aarch64" ;;
    *)
        echo "error: unsupported CPU architecture: $ARCH" >&2
        exit 1
        ;;
esac

if [ "$OS_TAG" = "linux" ] && [ "$ARCH_TAG" != "x86_64" ]; then
    echo "error: prebuilt Linux binaries are currently published for x86_64 (detected $ARCH)." >&2
    echo "You can build from source with: cargo install --git https://github.com/$REPO dbmng-app" >&2
    exit 1
fi

ARCHIVE="dbmng-${OS_TAG}-${ARCH_TAG}.tar.gz"

if [ "$VERSION" = "latest" ]; then
    BASE_URL="https://github.com/${REPO}/releases/latest/download"
else
    BASE_URL="https://github.com/${REPO}/releases/download/${VERSION}"
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT INT TERM

echo "Downloading ${ARCHIVE} (${VERSION})..."
curl -fsSL "${BASE_URL}/${ARCHIVE}" -o "${TMP_DIR}/${ARCHIVE}"

if [ "$SKIP_VERIFY" = "1" ]; then
    echo "warning: skipping SHA-256 checksum verification (DBMNG_SKIP_VERIFY=1)" >&2
else
    if ! curl -fsSL "${BASE_URL}/SHA256SUMS.txt" -o "${TMP_DIR}/SHA256SUMS.txt"; then
        echo "error: failed to download SHA256SUMS.txt (set DBMNG_SKIP_VERIFY=1 to bypass)" >&2
        exit 1
    fi
    EXPECTED="$(awk -v file="$ARCHIVE" '$2 == file { print $1 }' "${TMP_DIR}/SHA256SUMS.txt")"
    if [ -z "$EXPECTED" ]; then
        echo "error: no SHA-256 entry found for ${ARCHIVE} in SHA256SUMS.txt" >&2
        exit 1
    fi
    if command -v sha256sum >/dev/null 2>&1; then
        ACTUAL="$(sha256sum "${TMP_DIR}/${ARCHIVE}" | awk '{ print $1 }')"
    elif command -v shasum >/dev/null 2>&1; then
        ACTUAL="$(shasum -a 256 "${TMP_DIR}/${ARCHIVE}" | awk '{ print $1 }')"
    else
        echo "error: neither sha256sum nor shasum found to verify download (set DBMNG_SKIP_VERIFY=1 to bypass)" >&2
        exit 1
    fi
    if [ "$ACTUAL" != "$EXPECTED" ]; then
        echo "error: SHA-256 checksum mismatch for ${ARCHIVE}" >&2
        echo "  expected: ${EXPECTED}" >&2
        echo "  actual:   ${ACTUAL}" >&2
        exit 1
    fi
    echo "Verified SHA-256 checksum."
fi

mkdir -p "$INSTALL_DIR"
tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "${TMP_DIR}"
install -m 755 "${TMP_DIR}/dbmng" "${INSTALL_DIR}/dbmng"

if [ "$OS_TAG" = "linux" ] && [ -f "${TMP_DIR}/dbmng.desktop" ]; then
    APP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
    mkdir -p "$APP_DIR"
    sed "s|^Exec=.*|Exec=${INSTALL_DIR}/dbmng|" "${TMP_DIR}/dbmng.desktop" > "${APP_DIR}/dbmng.desktop"
    echo "Installed desktop launcher to ${APP_DIR}/dbmng.desktop"
fi

echo ""
echo "dbmng installed to ${INSTALL_DIR}/dbmng"

case ":${PATH}:" in
    *":${INSTALL_DIR}:"*) ;;
    *)
        echo ""
        echo "Note: ${INSTALL_DIR} is not in your PATH. Add it with:"
        echo "  export PATH=\"${INSTALL_DIR}:\$PATH\""
        ;;
esac

echo "Run 'dbmng' to launch."
