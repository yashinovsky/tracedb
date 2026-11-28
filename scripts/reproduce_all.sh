#!/usr/bin/env bash
# End-to-end one-command reproduction script for tracedb-stage1.
# Installs dependencies, fetches RTL fixtures, generates traces & slang ASTs,
# runs 1,000-probe bit-exactness verification, and executes all benchmark suites.
#
# Usage:
#   ./scripts/reproduce_all.sh [all|picorv32|cv32e40p|veer|redmule] [--skip-setup] [--skip-sqlite] [--quick]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SCRIPTS="$ROOT/scripts"

TARGET="all"
SKIP_SETUP=0
SKIP_SQLITE=0
QUICK=0

for arg in "$@"; do
  case "$arg" in
    all|picorv32|cv32e40p|veer|redmule) TARGET="$arg" ;;
    --skip-setup)  SKIP_SETUP=1 ;;
    --skip-sqlite) SKIP_SQLITE=1 ;;
    --quick)       QUICK=1 ;;
    -h|--help)
      sed -n '2,10p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown argument: $arg" >&2
      echo "Usage: $0 [all|picorv32|cv32e40p|veer|redmule] [--skip-setup] [--skip-sqlite] [--quick]" >&2
      exit 2
      ;;
  esac
done

QUICK_FLAG=()
if [[ "$QUICK" -eq 1 ]]; then
  QUICK_FLAG=(--quick)
fi

SQLITE_FLAG=()
if [[ "$SKIP_SQLITE" -eq 1 ]]; then
  SQLITE_FLAG=(--skip-sqlite)
fi

echo "================================================================="
echo "  tracedb-stage1 Reproducible Benchmark Pipeline"
echo "  Target: $TARGET | skip_setup=$SKIP_SETUP | skip_sqlite=$SKIP_SQLITE | quick=$QUICK"
echo "================================================================="

if [[ "$SKIP_SETUP" -eq 0 ]]; then
  "$SCRIPTS/setup_env.sh"
fi

"$SCRIPTS/fetch_fixtures.sh" "$TARGET"

if [[ "$TARGET" == "all" || "$TARGET" == "picorv32" ]]; then
  "$SCRIPTS/gen_traces_picorv32.sh" "${QUICK_FLAG[@]}"
fi
if [[ "$TARGET" == "all" || "$TARGET" == "cv32e40p" ]]; then
  "$SCRIPTS/gen_traces_cv32e40p.sh" "${QUICK_FLAG[@]}"
fi
if [[ "$TARGET" == "all" || "$TARGET" == "veer" ]]; then
  "$SCRIPTS/gen_traces_veer.sh" "${QUICK_FLAG[@]}"
fi
if [[ "$TARGET" == "all" || "$TARGET" == "redmule" ]]; then
  "$SCRIPTS/gen_traces_redmule.sh" "${QUICK_FLAG[@]}"
fi

"$SCRIPTS/verify_all.sh" "$TARGET"

if [[ "$TARGET" == "all" || "$TARGET" == "picorv32" ]]; then
  echo "==> [bench] Running PicoRV32 benchmark suite"
  python3 "$SCRIPTS/run_bench.py" "${SQLITE_FLAG[@]}"
fi
if [[ "$TARGET" == "all" || "$TARGET" == "cv32e40p" ]]; then
  echo "==> [bench] Running 4-state CV32E40P 8-core cluster benchmark suite"
  python3 "$SCRIPTS/run_bench_cv32e40p.py"
fi
if [[ "$TARGET" == "all" || "$TARGET" == "veer" ]]; then
  echo "==> [bench] Running VeeR EH1 benchmark suite"
  python3 "$SCRIPTS/run_bench_veer.py"
fi
if [[ "$TARGET" == "all" || "$TARGET" == "redmule" ]]; then
  echo "==> [bench] Running PULP RedMulE AI accelerator benchmark suite"
  python3 "$SCRIPTS/run_bench_redmule.py"
fi

echo ""
echo "================================================================="
echo "  Reproduction Complete! Output JSONs in: $ROOT/out/"
echo "  Compare against reference results in:"
echo "    - $ROOT/benchmark_results.json"
echo "    - $ROOT/veer_benchmark_results.json"
echo "    - $ROOT/redmule_benchmark_results.json"
echo "================================================================="
