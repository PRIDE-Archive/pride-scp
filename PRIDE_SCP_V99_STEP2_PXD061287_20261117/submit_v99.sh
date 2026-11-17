#!/usr/bin/env bash
# Codon login host, as pst_prd: verify the v99 step-2 package + its SHA-locked PXD061287 source, run the CPU tests and the
# v88-vs-v99 audit regression on 8 saved v98 runs, then submit 8x qwen3.6:27b-t02 on A100. Records every job ID.
export PATH=/ebi/slurm/codon/bin:$PATH
ROOT='/nfs/research/juan/singj/pride-scp'
RUN="$ROOT/work/jcode_autonomous_v64"
DIR="$RUN/PRIDE_SCP_V99_STEP2_PXD061287_20261117"
CONTROL=${V99_CONTROL:-positive}
case $CONTROL in positive) WSN=PXD061287_condition_mask; TAG=step2;; negative) WSN=PXD061287_replicate_negative; TAG=step2b_negative;; *) echo BAD_CONTROL; exit 2;; esac
SRC="$DIR/source/$WSN"
JOBFILE="$RUN/reports/v99_${TAG}_job_ids.tsv"
N=${V99_N:-8}

submit_v99() {
  [ "$(id -un)" = pst_prd ] || { echo 'V99=BLOCKED_NOT_PST_PRD'; return 2; }
  [ -s "$JOBFILE" ] && { echo 'V99=SKIPPED_ALREADY_SUBMITTED'; cat "$JOBFILE"; return 0; }
  (cd "$DIR" && sha256sum -c --quiet SHA256SUMS) || { echo 'V99=BLOCKED_PACKAGE_SHA'; return 2; }
  # Unchanged pieces must still equal the pinned v88/v74 originals.
  cmp -s "$DIR/audit/reference_v84_audit.py" "$RUN/PRIDE_SCP_V88_JCODE_SINGLE_EDIT_PILOT_20261101/reference_v84_audit.py" || { echo 'V99=BLOCKED_REFERENCE_AUDIT_DIFFERS'; return 2; }
  [ "$(diff "$RUN/PRIDE_SCP_V74_JCODE_64K_SCIENCE_20261025/audit_context64_science.py" "$DIR/audit/audit_context64_science.py" | grep -c '^[<>]')" = 3 ] || { echo 'V99=BLOCKED_V74_AUDIT_DIFF'; return 2; }
  for f in apply_evidence_edits.py validate_workspace.py change_ledger.tsv; do
    cmp -s "$SRC/$f" "$ROOT/work/jcode_science_v50/disposable_v51/PXD041388_zpqy_fvp/$f" || { echo "V99=BLOCKED_TOOL_NOT_ORIGINAL:$f"; return 2; }
  done
  [ ! -e "$SRC/proposals.tsv" ] && [ ! -e "$SRC/hidden" ] && [ ! -e "$SRC/hidden_negative" ] || { echo 'V99=BLOCKED_SOURCE_STATE'; return 2; }
  local pre; pre=$(mktemp -d /tmp/v99pre.XXXXXX)
  python3 "$DIR/prepare_scratch_v99.py" --workspace "$SRC" --scratch "$pre/ws" > /dev/null; local src_rc=$?
  chmod -R u+rwX "$pre"; rm -rf -- "$pre"
  [ "$src_rc" -eq 0 ] || { echo 'V99=BLOCKED_SOURCE'; return 2; }
  echo 'V99_FROZEN_SOURCE=PASS'
  (cd "$DIR" && PYTHONDONTWRITEBYTECODE=1 timeout 180 python3 -m unittest discover -s tests -q < /dev/null) && bash -n "$DIR/jcode_one_edit_gpu_v99.sbatch" || { echo 'V99=BLOCKED_TESTS'; return 2; }
  bash "$DIR/regression_v88_vs_v99.sh" "$DIR/audit" | tee /dev/stderr | grep -q '^REGRESSION_FAIL=0$' || { echo 'V99=BLOCKED_AUDIT_REGRESSION'; return 2; }
  echo 'V99_PREFLIGHT=PASS'
  local i job
  : > "$JOBFILE.partial"
  for i in $(seq 1 "$N"); do
    job=$(sbatch --parsable --gres=gpu:a100:1 --job-name="pride-v99-$TAG-$i" --cpus-per-task=4 --mem=64G --time=01:10:00 \
          --export=ALL,PRIDE_MODEL=27b-t02,PRIDE_CONTROL=$CONTROL --output="$RUN/reports/single-edit-v99-27b-t02-%j.out" \
          "$DIR/jcode_one_edit_gpu_v99.sbatch") || { echo "V99=SUBMIT_FAILED_AT_$i"; break; }
    printf '%s\t27b-t02\n' "$job" >> "$JOBFILE.partial"
  done
  mv "$JOBFILE.partial" "$JOBFILE" && cat "$JOBFILE"
}
submit_v99
