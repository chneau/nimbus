#!/usr/bin/env bash
set -euo pipefail
cargo build --release --target x86_64-pc-windows-gnu -p nimbus
BIN=/build/target/x86_64-pc-windows-gnu/release/nimbus.exe
OUT=target/windows
mkdir -p "$OUT"
cp "$BIN" "$OUT/nimbus.exe"
(cd "$OUT" && zip -q -9 nimbus-windows-x86_64.zip nimbus.exe)
(cd "$OUT" && sha256sum nimbus-windows-x86_64.zip > SHA256SUMS)
file "$OUT/nimbus.exe"
echo "Built $OUT/nimbus-windows-x86_64.zip"
