#!/usr/bin/env bash
set -euo pipefail

SIF="${SDRF_VALIDATOR_SIF:?set SDRF_VALIDATOR_SIF to the Codon container image}"
BIND_ROOT="${SDRF_VALIDATOR_BIND_ROOT:-/nfs/research/juan/singj/pride-scp}"

exec singularity exec --cleanenv \
  --bind "$BIND_ROOT:$BIND_ROOT" \
  "$SIF" \
  /opt/pride-scp/venv/bin/parse_sdrf "$@"
