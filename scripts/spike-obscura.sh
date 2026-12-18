#!/data/data/com.termux/files/usr/bin/sh
# Spike/contract test Obscura di perangkat (Termux aarch64).
# Gerbang bukti sebelum Obscura dinyatakan browser utama NekoAgent:
# binary harus jalan, render fixture JS lokal, dan mengeluarkan DOM hasil
# render (bukan HTML mentah). Semua fixture lokal; tidak ada jaringan.
# Pemakaian: sh scripts/spike-obscura.sh [path-binary-obscura]
set -eu

OBSCURA="${1:-${OBSCURA_PATH:-obscura}}"
command -v "$OBSCURA" >/dev/null 2>&1 || [ -x "$OBSCURA" ] || {
  echo "GAGAL: binary Obscura tidak ditemukan: $OBSCURA" >&2
  echo "Build: scripts/build-obscura-android.sh (di CI/mesin x86_64), lalu salin ke HP." >&2
  exit 1
}

TMPDIR_SPIKE="$(mktemp -d)"
trap 'rm -rf "$TMPDIR_SPIKE"' EXIT INT TERM

# Fixture: konten hanya muncul setelah JavaScript jalan.
cat > "$TMPDIR_SPIKE/fixture.html" <<'EOF'
<!doctype html>
<html><head><title>Spike</title></head>
<body>
<div id="app">belum-render</div>
<script>
  document.getElementById('app').textContent = 'render-ok-' + (40 + 2);
  var b = document.createElement('button');
  b.id = 'tombol'; b.textContent = 'Klik Saya';
  document.body.appendChild(b);
</script>
</body></html>
EOF

echo "== 1. --version =="
"$OBSCURA" --version

echo "== 2. render fixture lokal (JS harus jalan) =="
OUT="$TMPDIR_SPIKE/dom.html"
# Antarmuka CLI Obscura upstream (terverifikasi di commit d72fb83):
# `obscura fetch --dump html <url>` mengeluarkan DOM hasil render JS.
START=$(date +%s)
if ! timeout 60 "$OBSCURA" fetch --dump html "file://$TMPDIR_SPIKE/fixture.html" > "$OUT" 2>"$TMPDIR_SPIKE/stderr.log"; then
  echo "GAGAL: Obscura keluar dengan error saat render." >&2
  cat "$TMPDIR_SPIKE/stderr.log" >&2 || true
  exit 1
fi

fail=0
grep -q "render-ok-42" "$OUT" || { echo "GAGAL: hasil render JS tidak ada di DOM (render-ok-42)." >&2; fail=1; }
grep -q "Klik Saya" "$OUT" || { echo "GAGAL: elemen hasil JS tidak ada di DOM." >&2; fail=1; }
grep -q "belum-render" "$OUT" && { echo "GAGAL: DOM masih berisi keadaan sebelum JS." >&2; fail=1; }
[ "$fail" -eq 0 ] || { echo "--- DOM yang didapat ---" >&2; cat "$OUT" >&2; exit 1; }

echo "== 3. stabilitas: 3x render berturut-turut =="
i=1
while [ "$i" -le 3 ]; do
  timeout 60 "$OBSCURA" fetch --dump html "file://$TMPDIR_SPIKE/fixture.html" > "$TMPDIR_SPIKE/dom-$i.html" 2>/dev/null \
    || { echo "GAGAL: render ke-$i error (crash/OOM/phantom killer?)." >&2; exit 1; }
  grep -q "render-ok-42" "$TMPDIR_SPIKE/dom-$i.html" || { echo "GAGAL: render ke-$i tidak lengkap." >&2; exit 1; }
  i=$((i + 1))
done

echo "render pertama: $(( $(date +%s) - START )) detik"
ls -l "$OBSCURA" 2>/dev/null || true
echo "LULUS: Obscura render JS lokal stabil di perangkat ini."
echo "Catat hasil (versi, model HP, Android) di CHANGELOG sebelum menjadikannya browser utama."
