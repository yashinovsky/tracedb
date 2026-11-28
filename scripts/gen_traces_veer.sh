#!/usr/bin/env bash
# Elaborate CHIPS Alliance VeeR EH1 with slang, build Verilator FST & VCD simulators,
# and generate CoreMark (cmark.hex) traces for 100k (FST+VCD) and 500k (FST) cycles.
# Usage: ./scripts/gen_traces_veer.sh [--quick]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
QUICK=0
if [[ "${1:-}" == "--quick" ]]; then
  QUICK=1
fi

RV_ROOT="$ROOT/fixtures/veer-eh1"
if [[ ! -f "$RV_ROOT/configs/veer.config" ]]; then
  echo "ERROR: $RV_ROOT not found. Run ./scripts/fetch_fixtures.sh veer first." >&2
  exit 1
fi

BUILD="$ROOT/out/veer_build"
SNAP="$BUILD/snapshots/default"
mkdir -p "$BUILD" "$ROOT/traces"

JOBS="$(sysctl -n hw.ncpu 2>/dev/null || nproc 2>/dev/null || echo 4)"
LZ4_CFLAGS=""
LZ4_LDFLAGS=""
if command -v brew >/dev/null 2>&1; then
  BREW_PREFIX="$(brew --prefix)"
  LZ4_CFLAGS="-I${BREW_PREFIX}/include"
  LZ4_LDFLAGS="-L${BREW_PREFIX}/lib"
fi

echo "==> [veer] Generating default VeeR EH1 configuration (iccm_enable=1)"
RV_ROOT="$RV_ROOT" BUILD_PATH="$SNAP" "$RV_ROOT/configs/veer.config" -target=default -set iccm_enable
if ! grep -q '`undef ASSERT_ON' "$SNAP/common_defines.vh"; then
  echo '`undef ASSERT_ON' >> "$SNAP/common_defines.vh"
fi

echo "==> [veer] Elaborating VeeR EH1 with slang -> out/veer_build/veer_ast.json"
sed 's/^-v //' "$RV_ROOT/testbench/flist" > "$BUILD/slang_flist"
RV_ROOT="$RV_ROOT" slang --single-unit --top tb_top -DVERILATOR \
  -I"$RV_ROOT/design/include" \
  -I"$RV_ROOT/design/lib" \
  -I"$SNAP" \
  -I"$RV_ROOT/testbench" \
  "$SNAP/common_defines.vh" \
  "$RV_ROOT/design/include/veer_types.sv" \
  -f "$BUILD/slang_flist" \
  "$RV_ROOT/testbench/tb_top.sv" \
  "$RV_ROOT/testbench/ahb_sif.sv" \
  --ast-json "$BUILD/veer_ast.json" \
  --ast-json-source-info \
  --ast-json-detailed-types \
  --ignore-unknown-modules \
  -Wnone

COMMON_VFLAGS=(
  --cc --build -j "$JOBS"
  --output-split 20000 --output-split-cfuncs 2000 --output-split-ctrace 2000
  --prefix Vtb_top
  -MAKEFLAGS "OPT_FAST=-O1 OPT_SLOW=-O0"
  "$SNAP/common_defines.vh"
  "$RV_ROOT/design/include/veer_types.sv"
  -I"$RV_ROOT/design/include"
  -I"$RV_ROOT/design/lib"
  -I"$SNAP"
  -I"$RV_ROOT/testbench"
  -Wno-UNOPTFLAT -Wno-WIDTH -Wno-CASEINCOMPLETE -Wno-UNSIGNED -Wno-CMPCONST
  -Wno-WIDTHEXPAND -Wno-WIDTHTRUNC -Wno-INITIALDLY -Wno-LATCH -Wno-MULTIDRIVEN -Wno-TIMESCALEMOD
  -f "$RV_ROOT/testbench/flist"
  "$RV_ROOT/testbench/tb_top.sv"
  "$RV_ROOT/testbench/ahb_sif.sv"
  --top-module tb_top
  --exe "$ROOT/fixtures/veer_tb_bench.cpp"
  --trace-structs
)

echo "==> [veer] Building Verilator FST simulator (jobs=$JOBS)"
rm -rf "$BUILD/obj_fst"
RV_ROOT="$RV_ROOT" verilator "${COMMON_VFLAGS[@]}" \
  -Mdir "$BUILD/obj_fst" \
  -CFLAGS "-std=c++17 -DTRACE_FST ${LZ4_CFLAGS}" \
  ${LZ4_LDFLAGS:+-LDFLAGS "$LZ4_LDFLAGS"} \
  --trace-fst

echo "==> [veer] Building Verilator VCD simulator (jobs=$JOBS)"
rm -rf "$BUILD/obj_vcd"
RV_ROOT="$RV_ROOT" verilator "${COMMON_VFLAGS[@]}" \
  -Mdir "$BUILD/obj_vcd" \
  -CFLAGS "-std=c++17" \
  --trace

echo "==> [veer] Simulating CoreMark 100,000 cycles -> FST + VCD"
mkdir -p "$BUILD/run_100k_fst" "$BUILD/run_100k_vcd"
ln -sf "$RV_ROOT/testbench/hex/cmark.hex" "$BUILD/run_100k_fst/program.hex"
ln -sf "$RV_ROOT/testbench/hex/cmark.hex" "$BUILD/run_100k_vcd/program.hex"
(cd "$BUILD/run_100k_fst" && "$BUILD/obj_fst/Vtb_top" --cycles 100000 --out "$ROOT/traces/veer_100k.fst")
(cd "$BUILD/run_100k_vcd" && "$BUILD/obj_vcd/Vtb_top" --cycles 100000 --out "$ROOT/traces/veer_100k.vcd")

if [[ "$QUICK" -eq 0 ]]; then
  echo "==> [veer] Simulating CoreMark 500,000 cycles -> FST"
  mkdir -p "$BUILD/run_500k_fst"
  ln -sf "$RV_ROOT/testbench/hex/cmark.hex" "$BUILD/run_500k_fst/program.hex"
  (cd "$BUILD/run_500k_fst" && "$BUILD/obj_fst/Vtb_top" --cycles 500000 --out "$ROOT/traces/veer_500k.fst")
else
  echo "==> [veer] Skipping 500k-cycle workload (--quick)"
fi

ls -lh "$ROOT/traces"/veer_*.fst "$ROOT/traces"/veer_*.vcd 2>/dev/null || true
echo "==> [veer] Done!"
