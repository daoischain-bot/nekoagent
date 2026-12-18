#!/data/data/com.termux/files/usr/bin/sh
# Installer NekoAgent untuk Termux (aarch64).
# Satu baris:
#   curl -fsSL https://raw.githubusercontent.com/daoischain-bot/nekoagent/main/install.sh | sh
# Obscura (browser utama) opsional: NEKO_OBSCURA_URL + NEKO_OBSCURA_CHECKSUM_URL
# (checksum wajib bila URL diset). Tanpa itu browsing jatuh ke Chromium/fetch.
# Override sumber rilis:
#   NEKO_RELEASE_URL=https://contoh/neko-aarch64-linux-android \
#   NEKO_CHECKSUM_URL=https://contoh/neko-aarch64-linux-android.sha256 sh install.sh
# Aman: tidak menghapus data; folder ~/.nekoagent yang ada dipertahankan.
set -eu

PREFIX_DIR="${PREFIX:-/data/data/com.termux/files/usr}"
BIN_DIR="$PREFIX_DIR/bin"
NEKO_HOME_DIR="${NEKO_HOME:-$HOME/.nekoagent}"
ARCH="$(uname -m)"

if [ "$ARCH" != "aarch64" ] && [ "$ARCH" != "arm64" ]; then
  echo "NekoAgent rilis resmi hanya untuk aarch64 (terdeteksi: $ARCH)." >&2
  echo "Build dari sumber: cargo build --release (lihat README)." >&2
  exit 1
fi

RELEASE_URL="${NEKO_RELEASE_URL:-https://github.com/daoischain-bot/nekoagent/releases/latest/download/neko-aarch64-linux-android}"
CHECKSUM_URL="${NEKO_CHECKSUM_URL:-${RELEASE_URL}.sha256}"

mkdir -p "$BIN_DIR" "$NEKO_HOME_DIR" "$NEKO_HOME_DIR/logs" \
  "$NEKO_HOME_DIR/workspace" "$NEKO_HOME_DIR/snapshots" \
  "$NEKO_HOME_DIR/skills" "$NEKO_HOME_DIR/recipes" "$NEKO_HOME_DIR/artifacts"

TMP_BIN="$(mktemp "$BIN_DIR/.neko-download.XXXXXX")"
trap 'rm -f "$TMP_BIN"' EXIT INT TERM

echo "Mengunduh NekoAgent dari: $RELEASE_URL"
if command -v curl >/dev/null 2>&1; then
  curl -fL --retry 3 -o "$TMP_BIN" "$RELEASE_URL"
elif command -v wget >/dev/null 2>&1; then
  wget -O "$TMP_BIN" "$RELEASE_URL"
else
  echo "curl/wget tidak ada. Jalankan: pkg install curl" >&2
  exit 1
fi

# Verifikasi checksum wajib; checksum tidak tersedia/tidak cocok = batal.
if command -v sha256sum >/dev/null 2>&1; then
  TMP_SUM="$(mktemp)"
  if curl -fsSL -o "$TMP_SUM" "$CHECKSUM_URL" 2>/dev/null || wget -q -O "$TMP_SUM" "$CHECKSUM_URL" 2>/dev/null; then
    EXPECTED="$(awk '{print $1}' "$TMP_SUM" | head -n 1)"
    ACTUAL="$(sha256sum "$TMP_BIN" | awk '{print $1}')"
    rm -f "$TMP_SUM"
    if [ "$EXPECTED" != "$ACTUAL" ]; then
      echo "Checksum TIDAK cocok! Instalasi dibatalkan." >&2
      echo "  diharapkan: $EXPECTED" >&2
      echo "  didapat   : $ACTUAL" >&2
      exit 1
    fi
    echo "Checksum terverifikasi."
  else
    rm -f "$TMP_SUM"
    echo "Checksum tidak tersedia di $CHECKSUM_URL; instalasi dibatalkan." >&2
    exit 1
  fi
else
  echo "sha256sum tidak ada; jalankan: pkg install coreutils" >&2
  exit 1
fi

chmod 755 "$TMP_BIN"
# Pasang atomik di folder yang sama; binary lama diganti, data tidak disentuh.
mv -f "$TMP_BIN" "$BIN_DIR/neko"
trap - EXIT INT TERM

echo "Terpasang: $BIN_DIR/neko"
"$BIN_DIR/neko" version || true

if [ -n "${NEKO_OBSCURA_URL:-}" ]; then
  OBSCURA_SUM_URL="${NEKO_OBSCURA_CHECKSUM_URL:-${NEKO_OBSCURA_URL}.sha256}"
  TMP_OBSCURA="$(mktemp "$BIN_DIR/.obscura-download.XXXXXX")"
  echo "Mengunduh Obscura (browser utama) dari: $NEKO_OBSCURA_URL"
  curl -fL --retry 3 -o "$TMP_OBSCURA" "$NEKO_OBSCURA_URL" || wget -O "$TMP_OBSCURA" "$NEKO_OBSCURA_URL"
  TMP_OSUM="$(mktemp)"
  if curl -fsSL -o "$TMP_OSUM" "$OBSCURA_SUM_URL" 2>/dev/null || wget -q -O "$TMP_OSUM" "$OBSCURA_SUM_URL" 2>/dev/null; then
    OEXPECTED="$(awk '{print $1}' "$TMP_OSUM" | head -n 1)"
    OACTUAL="$(sha256sum "$TMP_OBSCURA" | awk '{print $1}')"
    rm -f "$TMP_OSUM"
    if [ "$OEXPECTED" != "$OACTUAL" ]; then
      echo "Checksum Obscura TIDAK cocok; Obscura tidak dipasang." >&2
      rm -f "$TMP_OBSCURA"; exit 1
    fi
  else
    rm -f "$TMP_OSUM" "$TMP_OBSCURA"
    echo "Checksum Obscura tidak tersedia; Obscura tidak dipasang." >&2; exit 1
  fi
  chmod 755 "$TMP_OBSCURA"
  mv -f "$TMP_OBSCURA" "$BIN_DIR/obscura"
  echo "Terpasang: $BIN_DIR/obscura"
  "$BIN_DIR/obscura" --version || echo "PERINGATAN: obscura --version gagal; jalankan spike-obscura.sh" >&2
else
  echo "Obscura tidak dipasang (NEKO_OBSCURA_URL kosong); browsing jatuh ke Chromium/fetch."
fi

if [ -t 0 ] && [ -t 1 ]; then
  echo ""
  echo "Menjalankan setup interaktif (semua langkah bisa dilewati)..."
  "$BIN_DIR/neko" setup || true
else
  echo "Non-interaktif: menjalankan setup --skip-all (default aman)."
  "$BIN_DIR/neko" setup --skip-all || true
fi

cat <<'EOF'

Langkah berikutnya:
  1. neko setup      atur provider AI + Telegram (boleh dilewati sebagian)
  2. neko doctor     cek kesehatan (tambah --deep untuk cek aktif)
  3. neko chat       chat dari terminal
  4. neko gateway start  jalankan gateway Telegram + heartbeat + cron
Dokumentasi: README.md, docs/CLI.md, docs/CONFIG.md, docs/LOGGING.md
EOF
