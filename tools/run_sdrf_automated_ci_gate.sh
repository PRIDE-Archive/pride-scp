#!/usr/bin/env bash
set -euo pipefail

# Run after SDRF generation. The gate owns the final approval flags.
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CANDIDATE="${1:?candidate SDRF TSV required}"
EVIDENCE="${2:?evidence manifest required}"
OUTPUT_DIR="${3:?output directory required}"
RAW_INVENTORY="${4:-}"
VALIDATOR="${VALIDATOR:-parse_sdrf}"

mkdir -p "$OUTPUT_DIR"
args=(
  "$ROOT/tools/check_sdrf_automated_ci_gate.py"
  "$CANDIDATE"
  "$EVIDENCE"
  --validator "$VALIDATOR"
  --validator-arg validate-sdrf
  --validator-arg=--sdrf_file
  --validator-arg '{candidate}'
  --validator-arg=--use_ols_cache_only
  --output "$OUTPUT_DIR/automated-ci.json"
  --flags-output "$OUTPUT_DIR/SAFETY_FLAGS.txt"
)
if [[ -n "$RAW_INVENTORY" ]]; then
  args+=(--raw-inventory "$RAW_INVENTORY")
fi

python3 "${args[@]}"
