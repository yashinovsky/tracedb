#!/usr/bin/env bash
# Clone the open-source RTL repositories for all benchmark targets (idempotent).
# Usage: ./scripts/fetch_fixtures.sh [all|picorv32|cv32e40p|veer|redmule]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="${1:-all}"

mkdir -p "$ROOT/fixtures"

fetch_picorv32() {
  if [[ -d "$ROOT/fixtures/picorv32/.git" ]]; then
    echo "  [ok] fixtures/picorv32 already cloned"
  else
    echo "  [clone] YosysHQ/picorv32 -> fixtures/picorv32"
    git clone --depth 1 https://github.com/YosysHQ/picorv32.git "$ROOT/fixtures/picorv32"
  fi
}

fetch_veer() {
  if [[ -d "$ROOT/fixtures/veer-eh1/.git" ]]; then
    echo "  [ok] fixtures/veer-eh1 already cloned"
  else
    echo "  [clone] chipsalliance/Cores-VeeR-EH1 -> fixtures/veer-eh1"
    git clone --depth 1 https://github.com/chipsalliance/Cores-VeeR-EH1.git "$ROOT/fixtures/veer-eh1"
  fi
}

fetch_redmule() {
  if [[ -d "$ROOT/fixtures/redmule/.git" ]]; then
    echo "  [ok] fixtures/redmule already cloned"
  else
    echo "  [clone] pulp-platform/redmule -> fixtures/redmule"
    git clone --depth 1 https://github.com/pulp-platform/redmule.git "$ROOT/fixtures/redmule"
  fi
  echo "  [bender] Checking out RedMulE SystemVerilog dependencies..."
  bender --dir "$ROOT/fixtures/redmule" checkout
}

fetch_cv32e40p() {
  if [[ -d "$ROOT/fixtures/cv32e40p/.git" ]]; then
    echo "  [ok] fixtures/cv32e40p already cloned"
  else
    echo "  [clone] openhwgroup/cv32e40p -> fixtures/cv32e40p"
    git clone --depth 1 https://github.com/openhwgroup/cv32e40p.git "$ROOT/fixtures/cv32e40p"
  fi
}

case "$TARGET" in
  all)
    fetch_picorv32
    fetch_cv32e40p
    fetch_veer
    fetch_redmule
    ;;
  picorv32) fetch_picorv32 ;;
  cv32e40p) fetch_cv32e40p ;;
  veer)     fetch_veer ;;
  redmule)  fetch_redmule ;;
  *)
    echo "Usage: $0 [all|picorv32|cv32e40p|veer|redmule]" >&2
    exit 2
    ;;
esac

echo "==> [fetch_fixtures] Complete for target: $TARGET"
