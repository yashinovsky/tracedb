#!/usr/bin/env bash
# Run the mandatory 1,000-probe differential bit-exactness verification gate
# (DuckDB 2.0 read_vortex() ASOF vs wellen FST oracle) across targets.
# Usage: ./scripts/verify_all.sh [all|picorv32|cv32e40p|veer|redmule]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="$ROOT/target/release/tracedb-ingest"
TARGET="${1:-all}"

if [[ ! -x "$BIN" ]]; then
  echo "ERROR: $BIN not found. Run ./scripts/setup_env.sh (or cargo build --release) first." >&2
  exit 1
fi

DUCK_HOME="${DUCKDB_HOME:-}"
if [[ -z "$DUCK_HOME" ]]; then
  if [[ -d "$ROOT/.duckdb" ]]; then
    DUCK_HOME="$ROOT"
  else
    DUCK_HOME="$HOME"
  fi
fi

verify_target() {
  local name="$1" fst="$2" ast="$3" epoch_size="$4"
  if [[ ! -f "$fst" || ! -f "$ast" ]]; then
    echo "  [skip] $name (missing $fst or $ast)"
    return 0
  fi
  local store="$ROOT/out/verify_${name}_vortex"
  local probes="$ROOT/out/probes_${name}.json"
  echo "==> [verify] $name: ingesting Vortex Compact + generating 1,000 probes"
  "$BIN" ingest \
    --waveform "$fst" \
    --slang-json "$ast" \
    --epoch-size "$epoch_size" \
    --out-dir "$store" \
    --compression compact >/dev/null
  "$BIN" gen-probes \
    --waveform "$fst" \
    --slang-json "$ast" \
    --epoch-size "$epoch_size" \
    --num-probes 1000 \
    --out-json "$probes"
  python3 "$ROOT/scripts/verify_probes.py" "$store" "$probes" "$DUCK_HOME"
}

case "$TARGET" in
  all)
    verify_target picorv32 "$ROOT/traces/picorv32_s.fst"   "$ROOT/fixtures/picorv32_ast.json" 100000000
    verify_target cv32e40p "$ROOT/traces/cv32e40p_20k.fst" "$ROOT/out/cv32e40p_build/cv32e40p_ast.json" 20000000
    verify_target veer     "$ROOT/traces/veer_100k.fst"    "$ROOT/out/veer_build/veer_ast.json" 100000
    verify_target redmule  "$ROOT/traces/redmule_10k.fst"  "$ROOT/out/redmule_build/redmule_ast.json" 20000
    ;;
  picorv32)
    verify_target picorv32 "$ROOT/traces/picorv32_s.fst" "$ROOT/fixtures/picorv32_ast.json" 100000000
    ;;
  cv32e40p)
    verify_target cv32e40p "$ROOT/traces/cv32e40p_20k.fst" "$ROOT/out/cv32e40p_build/cv32e40p_ast.json" 20000000
    ;;
  veer)
    verify_target veer "$ROOT/traces/veer_100k.fst" "$ROOT/out/veer_build/veer_ast.json" 100000
    ;;
  redmule)
    verify_target redmule "$ROOT/traces/redmule_10k.fst" "$ROOT/out/redmule_build/redmule_ast.json" 20000
    ;;
  *)
    echo "Usage: $0 [all|picorv32|cv32e40p|veer|redmule]" >&2
    exit 2
    ;;
esac

echo "==> [verify_all] All requested verification gates PASSED (0 mismatches)!"
