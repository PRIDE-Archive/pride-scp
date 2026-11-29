#!/usr/bin/env bash
set -euo pipefail

# Codon-only staging and submission helper. Do not run this on the laptop.
# It plans and generates Slurm workers. It intentionally does not call transfer
# without --dry-run or --generate-slurm.

ROOT=$(cd "$(dirname "$0")" && pwd)
SOURCE_LIST="$ROOT/PXD046467.raw.sources.txt"
DESTINATION=${PXD046467_RAW_DESTINATION:-/nfs/research/juan/DIA/singj/pride_transfer/PXD046467}
EVIDENCE="$DESTINATION/.pride-scp-transfer/pxd046467-restage-20261129"
BIN=${PRIDE_SCP_BIN:-$HOME/bin/pride-scp}
mkdir -p "$EVIDENCE"

sha256sum "$SOURCE_LIST" | tee "$EVIDENCE/source-list.sha256"

COMMON=(
  --dataset-list "$SOURCE_LIST"
  --destination "$DESTINATION"
  --include-regex '(?i)\.RAW$'
  --metadata-jobs 8
  --ftp-listing-jobs 1
  --ftp-listing-interval-ms 1000
  --ftp-retry-backoff-seconds 10
  --retries 6
  --ftp-tls required
  --manifest-out "$EVIDENCE/plan.json"
)

"$BIN" --no-progress transfer "${COMMON[@]}" \
  --dry-run 2>&1 | tee "$EVIDENCE/dry-run.log"

"$BIN" --no-progress transfer "${COMMON[@]}" \
  --generate-slurm \
  --slurm-jobs 8 \
  --slurm-time 2-00:00:00 \
  --slurm-mem 8G \
  --slurm-cpus-per-task 1 \
  --slurm-job-name pxd046467-raw \
  --slurm-script-dir "$EVIDENCE/slurm" \
  2>&1 | tee "$EVIDENCE/generate-slurm.log"

{
  printf 'staged_at_utc\t2026-11-29T20:20:36Z\n'
  printf 'accession\tPXD046467\n'
  printf 'source_list\t%s\n' "$SOURCE_LIST"
  printf 'source_list_sha256\t%s\n' "$(sha256sum "$SOURCE_LIST" | awk '{print $1}')"
  printf 'destination\t%s\n' "$DESTINATION"
  printf 'evidence_root\t%s\n' "$EVIDENCE"
  printf 'local_transfer_executed\tfalse\n'
  printf 'slurm_generated\ttrue\n'
  printf 'slurm_submitted_by_this_script\tfalse\n'
  printf 'review_required_before_sbatch\ttrue\n'
} > "$EVIDENCE/evidence.tsv"

cat <<EOF
PXD046467_RAW_RESTAGE=READY
EVIDENCE=$EVIDENCE
REVIEW=$EVIDENCE/plan.json $EVIDENCE/plan.tsv $EVIDENCE/evidence.tsv
SUBMIT_AFTER_REVIEW: sbatch $EVIDENCE/slurm/transfer-shard-*.sbatch
EOF
