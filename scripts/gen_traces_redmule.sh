#!/usr/bin/env bash
# Elaborate PULP RedMulE (8x8 = 64 FP16 FMA PEs, 288b TCDM) with slang,
# build Verilator FST & VCD simulators for fixtures/redmule_bench_tb.sv,
# and generate FP16 GEMM traces for 10k (FST+VCD) and 50k (FST) cycles.
# Usage: ./scripts/gen_traces_redmule.sh [--quick]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
QUICK=0
if [[ "${1:-}" == "--quick" ]]; then
  QUICK=1
fi

RM_DIR="$ROOT/fixtures/redmule"
if [[ ! -f "$RM_DIR/Bender.yml" ]]; then
  echo "ERROR: $RM_DIR not found. Run ./scripts/fetch_fixtures.sh redmule first." >&2
  exit 1
fi

BUILD="$ROOT/out/redmule_build"
mkdir -p "$BUILD" "$ROOT/traces"

JOBS="$(sysctl -n hw.ncpu 2>/dev/null || nproc 2>/dev/null || echo 4)"
LZ4_CFLAGS=""
LZ4_LDFLAGS=""
if command -v brew >/dev/null 2>&1; then
  BREW_PREFIX="$(brew --prefix)"
  LZ4_CFLAGS="-I${BREW_PREFIX}/include"
  LZ4_LDFLAGS="-L${BREW_PREFIX}/lib"
fi

echo "==> [redmule] Generating Bender filelists"
bender --dir "$RM_DIR" script verilator \
  -t rtl -t redmule_hwpe \
  -e cv32e40p -e cv32e40x -e ibex \
  -D COREV_ASSERT_OFF -D PACE_ENABLED \
  > "$BUILD/redmule_verilator.f"

# Exclude unused files that duplicate definitions or omit struct fields in strict slang elaboration
grep -v -E 'axi_to_mem\.sv|hci_core_split\.sv' "$BUILD/redmule_verilator.f" > "$BUILD/redmule_slang.f"

echo "==> [redmule] Elaborating RedMulE with slang -> out/redmule_build/redmule_ast.json"
slang --top redmule_bench_tb \
  --relax-enum-conversions \
  --allow-dup-initial-drivers \
  -f "$BUILD/redmule_slang.f" \
  "$ROOT/fixtures/redmule_bench_tb.sv" \
  --ast-json "$BUILD/redmule_ast.json" \
  --ast-json-source-info \
  --ast-json-detailed-types \
  --ignore-unknown-modules \
  -Wnone

COMMON_VFLAGS=(
  --cc --build -j "$JOBS"
  --output-split 20000 --output-split-cfuncs 2000 --output-split-ctrace 2000
  --bbox-unsup
  --prefix Vredmule_bench_tb
  -MAKEFLAGS "OPT_FAST=-O1 OPT_SLOW=-O0"
  -Wno-fatal --Wno-lint -Wno-UNOPTFLAT -Wno-MODDUP -Wno-BLKANDNBLK -Wno-ENUMVALUE
  -sv -f "$BUILD/redmule_verilator.f"
  "$ROOT/fixtures/redmule_bench_tb.sv"
  --top-module redmule_bench_tb
  --exe "$ROOT/fixtures/redmule_bench_tb.cpp"
  --trace-structs
)

echo "==> [redmule] Building Verilator FST simulator (jobs=$JOBS)"
rm -rf "$BUILD/obj_fst"
verilator "${COMMON_VFLAGS[@]}" \
  -Mdir "$BUILD/obj_fst" \
  -CFLAGS "-std=c++17 -DTRACE_FST ${LZ4_CFLAGS}" \
  ${LZ4_LDFLAGS:+-LDFLAGS "$LZ4_LDFLAGS"} \
  --trace-fst

echo "==> [redmule] Building Verilator VCD simulator (jobs=$JOBS)"
rm -rf "$BUILD/obj_vcd"
verilator "${COMMON_VFLAGS[@]}" \
  -Mdir "$BUILD/obj_vcd" \
  -CFLAGS "-std=c++17" \
  --trace

echo "==> [redmule] Simulating 32x32x32 FP16 GEMMs (10,000 cycles) -> FST + VCD"
"$BUILD/obj_fst/Vredmule_bench_tb" --cycles 10000 --out "$ROOT/traces/redmule_10k.fst"
"$BUILD/obj_vcd/Vredmule_bench_tb" --cycles 10000 --out "$ROOT/traces/redmule_10k.vcd"

if [[ "$QUICK" -eq 0 ]]; then
  echo "==> [redmule] Simulating 32x32x32 FP16 GEMMs (50,000 cycles) -> FST"
  "$BUILD/obj_fst/Vredmule_bench_tb" --cycles 50000 --out "$ROOT/traces/redmule_50k.fst"
else
  echo "==> [redmule] Skipping 50k-cycle workload (--quick)"
fi

ls -lh "$ROOT/traces"/redmule_*.fst "$ROOT/traces"/redmule_*.vcd 2>/dev/null || true
echo "==> [redmule] Done!"
