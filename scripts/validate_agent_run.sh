#!/usr/bin/env bash
# Validate every out/acc_part*/sdrf/*.sdrf.tsv with both validator versions.
# Usage: validate_agent_run.sh RUN_DIR  -> writes RUN_DIR/validation/{main,0.1.6}/PXD.txt
#                                       and RUN_DIR/validation_summary.tsv
set -euo pipefail
RUN=${1:?run dir}
JOBS=${JOBS:-8}
declare -A VENV=([main]=$HOME/.venvs/pride-scp-sdrf-main [0.1.6]=$HOME/.venvs/pride-scp-sdrf-016)
validate_one() {  # validator_bin report_dir run acc
  local f
  f=$(ls "$3"/out/acc_part*/sdrf/"$4".sdrf.tsv 2>/dev/null | head -1 || true)
  if [ -z "$f" ]; then
    echo "ERROR: no SDRF produced" > "$2/$4.txt"
  else
    if ! "$1" validate-sdrf -s "$f" --use_ols_cache_only > "$2/$4.txt" 2>&1; then
      printf '\nERROR: validate-sdrf failed\n' >> "$2/$4.txt"
    fi
  fi
}
export -f validate_one
for v in 0.1.6 main; do
  mkdir -p "$RUN/validation/$v"
  xargs -P "$JOBS" -I{} bash -c 'validate_one "$@"' _ "${VENV[$v]}/bin/parse_sdrf" "$RUN/validation/$v" "$RUN" {} < "$RUN/accessions.txt"
done
SUMMARY=$RUN/validation_summary.tsv
printf 'validator\taccession\terrors\tstatus\n' > "$SUMMARY"
for v in 0.1.6 main; do
  for acc in $(cat "$RUN/accessions.txt"); do
    n=$(grep -c '^ERROR' "$RUN/validation/$v/$acc.txt" || true)
    s=PASS; [ "$n" -gt 0 ] && s=FAIL
    printf '%s\t%s\t%s\t%s\n' "$v" "$acc" "$n" "$s" >> "$SUMMARY"
  done
done
awk -F'\t' 'NR>1{c[$1" "$4]++}END{for(k in c)print k,c[k]}' "$SUMMARY" | sort
