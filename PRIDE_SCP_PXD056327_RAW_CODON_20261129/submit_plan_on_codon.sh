#!/usr/bin/env bash
# Run from the Codon login host. This submits the plan-only job by default.
set -u

PACKAGE_DIR=${1:-$PWD/PRIDE_SCP_PXD056327_RAW_CODON_20261129}
MODE=${TRANSFER_MODE:-plan}
REMOTE=/tmp/pride-scp-pxd056327-raw-$$.sbatch

if [ ! -f "$PACKAGE_DIR/run_pxd056327_raw.sbatch" ]; then
  echo "ERROR: package not found: $PACKAGE_DIR/run_pxd056327_raw.sbatch" >&2
  exit 2
fi
if [ "$MODE" != plan ] && [ "$MODE" != execute ]; then
  echo 'ERROR: TRANSFER_MODE must be plan or execute' >&2
  exit 2
fi

scp "$PACKAGE_DIR/run_pxd056327_raw.sbatch" codon:"$REMOTE"
ssh codon "become pst_prd env TRANSFER_MODE='$MODE' sbatch --parsable '$REMOTE'" < /dev/null
