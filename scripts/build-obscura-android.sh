#!/usr/bin/env bash
# Build Obscura (browser utama NekoAgent) untuk aarch64-linux-android,
# varian render tanpa stealth.
#
# JUJUR SOAL PRASYARAT: ini build berat dan rapuh. Obscura menanam V8;
# untuk Android V8 harus dibangun dari sumber (V8_FROM_SOURCE=1) dengan
# NDK, dan patch series Android harus diterapkan. Build pertama bisa
# 1-3 jam dan butuh puluhan GB disk + RAM besar. Jalankan di CI
# (job workflow_dispatch `obscura-android`) atau mesin Linux x86_64,
# BUKAN di HP. Hasil akhir adalah gerbang bukti: spike-obscura.sh harus
# lulus di perangkat sebelum Obscura dinyatakan browser utama; bila gagal,
# NekoAgent jatuh ke Chromium/fetch secara jujur (lihat `neko doctor`).
set -euo pipefail

TARGET="aarch64-linux-android"
API_LEVEL="${ANDROID_API_LEVEL:-24}"
NDK_VERSION="${NDK_VERSION:-r28}"
OBSCURA_REPO="${OBSCURA_REPO:-https://github.com/h4ckf0r0day/obscura.git}"
OBSCURA_REF="${OBSCURA_REF:-d72fb83335a206f74f59b50677bbd98b768c837a}"
WORKDIR="${OBSCURA_WORKDIR:-$PWD/.obscura-build}"
OUTDIR="${OBSCURA_OUTDIR:-$PWD/dist}"
PATCH_DIR="${OBSCURA_PATCH_DIR:-$PWD/patches/obscura-android}"

fail() { echo "ERROR: $*" >&2; exit 1; }

command -v cargo >/dev/null || fail "cargo tidak ada; pasang rustup"
command -v git >/dev/null || fail "git tidak ada"
command -v python3 >/dev/null || fail "python3 wajib untuk build V8 (depot_tools/gn)"
[ "$(uname -m)" = "x86_64" ] || fail "build Obscura Android hanya didukung dari host x86_64 Linux (sekarang: $(uname -m))"

# --- NDK ---
if [ -z "${ANDROID_NDK_HOME:-}" ]; then
  for cand in "$HOME/Android/Sdk/ndk"/* "$HOME/android-ndk-${NDK_VERSION}" /opt/android-ndk*; do
    [ -d "$cand" ] && ANDROID_NDK_HOME="$cand" && break
  done
fi
[ -n "${ANDROID_NDK_HOME:-}" ] && [ -d "$ANDROID_NDK_HOME" ] || fail \
  "Android NDK ${NDK_VERSION} tidak ditemukan. Unduh dari developer.android.com/ndk lalu set ANDROID_NDK_HOME."
export ANDROID_NDK_HOME
echo "NDK: $ANDROID_NDK_HOME"

TOOLCHAIN="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin"
[ -x "$TOOLCHAIN/aarch64-linux-android${API_LEVEL}-clang" ] || \
  fail "clang target aarch64 API ${API_LEVEL} tidak ada di NDK"
export CC_aarch64_linux_android="$TOOLCHAIN/aarch64-linux-android${API_LEVEL}-clang"
export CXX_aarch64_linux_android="$TOOLCHAIN/aarch64-linux-android${API_LEVEL}-clang++"
export AR_aarch64_linux_android="$TOOLCHAIN/llvm-ar"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"
# Alignment halaman 16KB (Android 15+): segment ELF harus selaras 16384.
export RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=-Wl,-z,max-page-size=16384"

rustup target add "$TARGET" || fail "gagal menambah target $TARGET"

# --- sumber Obscura + patch series ---
mkdir -p "$WORKDIR" "$OUTDIR"
if [ ! -d "$WORKDIR/obscura/.git" ]; then
  git clone "$OBSCURA_REPO" "$WORKDIR/obscura"
fi
cd "$WORKDIR/obscura"
git fetch origin "$OBSCURA_REF" 2>/dev/null || git fetch --all --tags
git checkout "$OBSCURA_REF"
if [ -d "$PATCH_DIR" ]; then
  echo "Menerapkan patch series dari $PATCH_DIR"
  for patch in "$PATCH_DIR"/*.patch; do
    [ -e "$patch" ] || continue
    echo "  patch: $(basename "$patch")"
    git apply --check "$patch" || fail "patch $(basename "$patch") tidak bersih; perbarui patch series"
    git apply "$patch"
  done
else
  echo "PERINGATAN: tidak ada patch series di $PATCH_DIR; build upstream apa adanya kemungkinan gagal di Android." >&2
fi

# --- build: render tanpa stealth, V8 dari sumber ---
# Cache: CARGO_HOME/target dipertahankan antar-run; di CI pakai actions/cache.
export V8_FROM_SOURCE=1
# GN_ARGS tidak dipaksa: build.rs rusty_v8 sudah menurunkan target_os/cpu
# Android dari target triple; memaksa GN_ARGS berisiko menimpa argumen wajibnya.
# Bila perlu, user dapat menyetel GN_ARGS sendiri lewat environment.
echo "Membangun Obscura (render, tanpa stealth) untuk $TARGET API $API_LEVEL..."
echo "Catatan: build V8 dari sumber lama; jangan matikan di tengah."
# Binary clang/gn/ninja hasil unduhan build.rs v8 bisa kehilangan exec bit
# saat ekstrak (terbukti: llvm-ar Permission denied di langkah AR pertama).
# Perbaiki semua bin toolchain host+target yang sudah ada di cache sebelum
# cargo build; unduhan segar di tengah build pertama mungkin perlu satu
# rerun agar chmod ini mengenainya.
for bindir in \
  "target/release/build/clang/bin" \
  "target/$TARGET/release/build/clang/bin" \
  "target/release/build/ninja_gn_binaries" \
  "target/$TARGET/release/build/ninja_gn_binaries"; do
  if [ -d "$bindir" ]; then
    find "$bindir" -type f -exec chmod +x {} + 2>/dev/null || true
  fi
done
cargo build --release -j "${CARGO_BUILD_JOBS:-2}" -p obscura-cli --bin obscura --target "$TARGET" --no-default-features --features render

BIN="target/$TARGET/release/obscura"
[ -f "$BIN" ] || BIN="$(find "target/$TARGET/release" -maxdepth 1 -type f -executable | head -n 1)"
[ -n "$BIN" ] && [ -f "$BIN" ] || fail "binary Obscura tidak ditemukan setelah build"

cp "$BIN" "$OUTDIR/obscura-aarch64-linux-android"
chmod 755 "$OUTDIR/obscura-aarch64-linux-android"
(cd "$OUTDIR" && sha256sum obscura-aarch64-linux-android > obscura-aarch64-linux-android.sha256)

# Cek alignment 16KB
if command -v llvm-readelf >/dev/null || [ -x "$TOOLCHAIN/llvm-readelf" ]; then
  READELF="$(command -v llvm-readelf || echo "$TOOLCHAIN/llvm-readelf")"
  echo "Program headers (cek Align 0x4000):"
  "$READELF" -l "$OUTDIR/obscura-aarch64-linux-android" | grep -E 'LOAD|Align' || true
fi

echo "Selesai: $OUTDIR/obscura-aarch64-linux-android"
echo "Langkah wajib berikutnya: salin ke HP lalu jalankan scripts/spike-obscura.sh di Termux."
