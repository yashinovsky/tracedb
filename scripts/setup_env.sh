#!/usr/bin/env bash
# Install required tools (DuckDB 2.0+, Icarus Verilog, slang, Verilator, Bender, lz4),
# install the DuckDB `vortex` extension, and build the Rust `tracedb` workspace release binaries.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OS="$(uname -s)"

echo "==> [setup_env] Checking & installing EDA / database dependencies (OS: $OS)"

if [[ "$OS" == "Darwin" ]]; then
  if ! command -v brew >/dev/null 2>&1; then
    echo "ERROR: Homebrew is required on macOS. Install from https://brew.sh and re-run." >&2
    exit 1
  fi

  BREW_PKGS=(duckdb icarus-verilog sv2v svlang verilator bender lz4 python3 git)
  for pkg in "${BREW_PKGS[@]}"; do
    if brew list --formula "$pkg" >/dev/null 2>&1; then
      echo "  [ok] brew formula '$pkg' already installed"
    else
      echo "  [install] brew install $pkg"
      brew install "$pkg"
    fi
  done
elif [[ "$OS" == "Linux" ]]; then
  echo "  [info] Linux detected. Checking required binaries on PATH..."
  MISSING=()
  for bin in duckdb iverilog vvp sv2v slang verilator bender python3 git; do
    if ! command -v "$bin" >/dev/null 2>&1; then
      MISSING+=("$bin")
    fi
  done
  if (( ${#MISSING[@]} > 0 )); then
    cat >&2 <<EOF
ERROR: Missing required tools on Linux: ${MISSING[*]}
Suggested installation steps (Ubuntu/Debian):
  sudo apt-get update && sudo apt-get install -y iverilog verilator liblz4-dev zlib1g-dev build-essential git python3
  # DuckDB 2.0 LTS: https://duckdb.org/docs/installation/
  # slang (svlang): https://sv-lang.com/building.html
  # bender:         cargo install bender
EOF
    exit 1
  fi
else
  echo "ERROR: Unsupported OS '$OS'. Expected Darwin (macOS) or Linux." >&2
  exit 1
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "  [install] Rust toolchain not found; installing via rustup..."
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
  # shellcheck disable=SC1091
  source "$HOME/.cargo/env"
fi

echo "==> [setup_env] Verifying installed tool versions"
echo "  duckdb:    $(duckdb --version)"
echo "  iverilog:  $(iverilog -V | head -n 1)"
echo "  sv2v:      $(sv2v --version)"
echo "  slang:     $(slang --version)"
echo "  verilator: $(verilator --version)"
echo "  bender:    $(bender --version)"
echo "  rustc:     $(rustc --version)"

echo "==> [setup_env] Installing & verifying DuckDB 'vortex' extension"
duckdb -c "INSTALL vortex; LOAD vortex; SELECT 'vortex_extension_ok' AS status;"

echo "==> [setup_env] Running Rust unit tests & building workspace release binaries"
cd "$ROOT"
cargo test --workspace
cargo build --release --workspace

echo "==> [setup_env] Running Hello Vortex <-> DuckDB round-trip smoke test"
mkdir -p "$ROOT/out"
"$ROOT/target/release/hello_vortex" "$ROOT/out/hello.vortex"
duckdb -c "LOAD vortex; SELECT count(*) AS hello_rows FROM read_vortex('$ROOT/out/hello.vortex');"

echo "==> [setup_env] Done! Binaries ready at: $ROOT/target/release/tracedb-ingest and $ROOT/target/release/tracedb-mcp"
