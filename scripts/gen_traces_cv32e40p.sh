#!/usr/bin/env bash
# Convert OpenHW Group CV32E40P SystemVerilog RTL to 4-state Verilog via sv2v,
# elaborate the original SystemVerilog AST with slang 12.2, and simulate an 8-core
# CV32E40P cluster (10,474 signals, 1,257 scopes, 201 wide buses <=2048b) in authentic
# 4-state iverilog 13.0 (-fst) for 20k and 100k cycles.
# Usage: ./scripts/gen_traces_cv32e40p.sh [--quick]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
QUICK=0
if [[ "${1:-}" == "--quick" ]]; then
  QUICK=1
fi

CV_ROOT="$ROOT/fixtures/cv32e40p"
RTL="$CV_ROOT/rtl"
BHV="$CV_ROOT/bhv"
if [[ ! -f "$RTL/cv32e40p_top.sv" ]]; then
  echo "ERROR: $CV_ROOT not found. Run ./scripts/fetch_fixtures.sh cv32e40p first." >&2
  exit 1
fi

BUILD="$ROOT/out/cv32e40p_build"
mkdir -p "$BUILD" "$ROOT/traces"

SV_FILES=(
  "$RTL/include/cv32e40p_apu_core_pkg.sv"
  "$RTL/include/cv32e40p_fpu_pkg.sv"
  "$RTL/include/cv32e40p_pkg.sv"
  "$RTL/cv32e40p_if_stage.sv"
  "$RTL/cv32e40p_cs_registers.sv"
  "$RTL/cv32e40p_register_file_ff.sv"
  "$RTL/cv32e40p_load_store_unit.sv"
  "$RTL/cv32e40p_id_stage.sv"
  "$RTL/cv32e40p_aligner.sv"
  "$RTL/cv32e40p_decoder.sv"
  "$RTL/cv32e40p_compressed_decoder.sv"
  "$RTL/cv32e40p_fifo.sv"
  "$RTL/cv32e40p_prefetch_buffer.sv"
  "$RTL/cv32e40p_hwloop_regs.sv"
  "$RTL/cv32e40p_mult.sv"
  "$RTL/cv32e40p_int_controller.sv"
  "$RTL/cv32e40p_ex_stage.sv"
  "$RTL/cv32e40p_alu_div.sv"
  "$RTL/cv32e40p_alu.sv"
  "$RTL/cv32e40p_ff_one.sv"
  "$RTL/cv32e40p_popcnt.sv"
  "$RTL/cv32e40p_apu_disp.sv"
  "$RTL/cv32e40p_controller.sv"
  "$RTL/cv32e40p_obi_interface.sv"
  "$RTL/cv32e40p_prefetch_controller.sv"
  "$RTL/cv32e40p_sleep_unit.sv"
  "$RTL/cv32e40p_core.sv"
  "$RTL/cv32e40p_top.sv"
  "$BHV/cv32e40p_sim_clock_gate.sv"
)

echo "==> [cv32e40p] Converting SystemVerilog RTL to 4-state Verilog via sv2v"
sv2v --define=SYNTHESIS --define=CV32E40P_ASSERT_OFF \
  -I"$RTL/include" "${SV_FILES[@]}" \
  -w "$BUILD/cv32e40p_sv2v.v"

echo "==> [cv32e40p] Elaborating original SystemVerilog AST with slang -> out/cv32e40p_build/cv32e40p_ast.json"
slang --top cv32e40p_bench_tb --timescale 1ns/1ps -DSYNTHESIS -DCV32E40P_ASSERT_OFF \
  -I"$RTL/include" "${SV_FILES[@]}" "$ROOT/fixtures/cv32e40p_bench_tb.v" \
  --ast-json "$BUILD/cv32e40p_ast.json" \
  --ast-json-source-info \
  --ast-json-detailed-types \
  --ignore-unknown-modules \
  -Wnone

echo "==> [cv32e40p] Compiling 4-state iverilog simulator"
iverilog -g2012 -o "$BUILD/cv32e40p_sim.vvp" \
  "$BUILD/cv32e40p_sv2v.v" \
  "$ROOT/fixtures/cv32e40p_bench_tb.v"

echo "==> [cv32e40p] Simulating 8-core 4-state CV32E40P (20,000 cycles, fault @ 17,000) -> FST"
vvp "$BUILD/cv32e40p_sim.vvp" -fst +CYCLES=20000 +FAULT_CYCLE=17000 +OUT="$ROOT/traces/cv32e40p_20k.fst"

if [[ "$QUICK" -eq 0 ]]; then
  echo "==> [cv32e40p] Simulating 8-core 4-state CV32E40P (100,000 cycles, fault @ 85,000) -> FST"
  vvp "$BUILD/cv32e40p_sim.vvp" -fst +CYCLES=100000 +FAULT_CYCLE=85000 +OUT="$ROOT/traces/cv32e40p_100k.fst"
else
  echo "==> [cv32e40p] Skipping 100k-cycle workload (--quick)"
fi

ls -lh "$ROOT/traces"/cv32e40p_*.fst
echo "==> [cv32e40p] Done!"
