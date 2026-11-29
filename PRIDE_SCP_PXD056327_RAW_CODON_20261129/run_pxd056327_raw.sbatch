#!/usr/bin/env bash
#SBATCH --job-name=pride-pxd056327-raw
#SBATCH --output=%x-%j.out
#SBATCH --error=%x-%j.err
#SBATCH --cpus-per-task=2
#SBATCH --mem=4G
#SBATCH --time=24:00:00

set -u

ACCESSION=PXD056327
SOURCE='https://ftp.pride.ebi.ac.uk/pride/data/archive/2026/02/PXD056327/'
DESTINATION=${PRIDE_PXD056327_DESTINATION:-/nfs/research/juan/DIA/singj/pride_transfer/PXD056327}
BIN=${PRIDE_SCP_BIN:-/nfs/research/juan/singj/pride-scp/target/release/pride-scp}
MODE=${TRANSFER_MODE:-plan}
EVIDENCE="$DESTINATION/.pride-scp-transfer/evidence-$ACCESSION-$SLURM_JOB_ID"
SCRIPT_DIR="$EVIDENCE/slurm"
MANIFEST="$EVIDENCE/transfer-plan.tsv"
SUMMARY="$EVIDENCE/job-summary.txt"

mkdir -p "$EVIDENCE"
{
  printf 'accession=%s\n' "$ACCESSION"
  printf 'job_id=%s\n' "${SLURM_JOB_ID:-none}"
  printf 'host=%s\n' "$(hostname)"
  printf 'user=%s\n' "$(id -un)"
  printf 'mode=%s\n' "$MODE"
  printf 'source=%s\n' "$SOURCE"
  printf 'destination=%s\n' "$DESTINATION"
  printf 'started_at=%s\n' "$(date -Is)"
} | tee "$SUMMARY"

if [ "$(id -un)" != pst_prd ]; then
  echo 'ERROR: this job must run as pst_prd' | tee -a "$SUMMARY"
  exit 2
fi
if [ ! -x "$BIN" ]; then
  echo "ERROR: pride-scp binary is not executable: $BIN" | tee -a "$SUMMARY"
  exit 2
fi
if [ "$MODE" != plan ] && [ "$MODE" != execute ]; then
  echo 'ERROR: TRANSFER_MODE must be plan or execute' | tee -a "$SUMMARY"
  exit 2
fi

COMMON=(
  --source "$SOURCE"
  --destination "$DESTINATION"
  --include-regex '(?i)\.raw$'
  --metadata-jobs 4
  --ftp-listing-jobs 1
  --ftp-listing-interval-ms 1000
  --ftp-retry-backoff-seconds 10
  --retries 6
  --manifest-out "$MANIFEST"
)

if [ "$MODE" = plan ]; then
  "$BIN" transfer "${COMMON[@]}" --dry-run | tee -a "$SUMMARY"
  rc=${PIPESTATUS[0]}
else
  "$BIN" transfer "${COMMON[@]}" \
    --generate-slurm \
    --submit-slurm \
    --slurm-jobs 8 \
    --slurm-time 24:00:00 \
    --slurm-mem 4G \
    --slurm-cpus-per-task 2 \
    --slurm-script-dir "$SCRIPT_DIR" \
    --slurm-job-name pride-pxd056327-raw \
    --sbatch-arg=--export=ALL \
    | tee -a "$SUMMARY"
  rc=${PIPESTATUS[0]}
fi

printf 'finished_at=%s\nexit_code=%s\n' "$(date -Is)" "$rc" | tee -a "$SUMMARY"
if [ -f "$MANIFEST" ]; then
  sha256sum "$MANIFEST" | tee "$EVIDENCE/transfer-plan.tsv.sha256"
fi
exit "$rc"
