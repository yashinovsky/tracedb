#!/usr/bin/env bash
# Generate slang AST JSON and authentic 4-state Icarus Verilog FST/VCD traces for PicoRV32.
# Usage: ./scripts/gen_traces_picorv32.sh [--quick]
#   --quick  Generate only S (100k) and M (1M) cycles (skip 10M-cycle L workload).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
QUICK=0
if [[ "${1:-}" == "--quick" ]]; then
  QUICK=1
fi

PICO_DIR="$ROOT/fixtures/picorv32"
if [[ ! -f "$PICO_DIR/picorv32.v" ]]; then
  echo "ERROR: $PICO_DIR/picorv32.v not found. Run ./scripts/fetch_fixtures.sh picorv32 first." >&2
  exit 1
fi

mkdir -p "$ROOT/traces"

echo "==> [picorv32] Elaborating RTL with slang -> fixtures/picorv32_ast.json"
slang --top tb_bench \
  --ast-json "$ROOT/fixtures/picorv32_ast.json" \
  --ast-json-source-info \
  --ast-json-detailed-types \
  "$PICO_DIR/picorv32.v" \
  "$ROOT/fixtures/tb_bench.v"

echo "==> [picorv32] Compiling 4-state testbench with iverilog"
iverilog -g2012 -o "$ROOT/traces/picorv32_sim.vvp" \
  "$PICO_DIR/picorv32.v" \
  "$ROOT/fixtures/tb_bench.v"

echo "==> [picorv32] Simulating Workload S (100,000 cycles) -> FST + VCD"
vvp "$ROOT/traces/picorv32_sim.vvp" -fst +CYCLES=100000 +X_FAULT_CYCLE=85000 +DUMP_FILE="$ROOT/traces/picorv32_s.fst"
vvp "$ROOT/traces/picorv32_sim.vvp"      +CYCLES=100000 +X_FAULT_CYCLE=85000 +DUMP_FILE="$ROOT/traces/picorv32_s.vcd"

echo "==> [picorv32] Simulating Workload M (1,000,000 cycles) -> FST + VCD"
vvp "$ROOT/traces/picorv32_sim.vvp" -fst +CYCLES=1000000 +X_FAULT_CYCLE=850000 +DUMP_FILE="$ROOT/traces/picorv32_m.fst"
vvp "$ROOT/traces/picorv32_sim.vvp"      +CYCLES=1000000 +X_FAULT_CYCLE=850000 +DUMP_FILE="$ROOT/traces/picorv32_m.vcd"

if [[ "$QUICK" -eq 0 ]]; then
  echo "==> [picorv32] Simulating Workload L (10,000,000 cycles) -> FST"
  vvp "$ROOT/traces/picorv32_sim.vvp" -fst +CYCLES=10000000 +X_FAULT_CYCLE=8500000 +DUMP_FILE="$ROOT/traces/picorv32_l.fst"
else
  echo "==> [picorv32] Skipping Workload L (--quick)"
fi

ls -lh "$ROOT/traces"/picorv32_*.fst "$ROOT/traces"/picorv32_*.vcd 2>/dev/null || true
echo "==> [picorv32] Done!"
