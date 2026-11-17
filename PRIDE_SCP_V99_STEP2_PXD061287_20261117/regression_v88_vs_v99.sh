#!/bin/bash
# Run on Codon as pst_prd: old (v98i) vs new (v99) audit on saved v98 runs must give identical JSON (apart from nothing).
set -u
RUN=/nfs/research/juan/singj/pride-scp/work/jcode_autonomous_v64
OLD=$RUN/PRIDE_SCP_V98I_JCODE_MODEL_AB_20261116/audit
NEW=$1
SRC=/nfs/research/juan/singj/pride-scp/work/jcode_science_v50/disposable_v51/PXD041388_zpqy_fvp
OUT=$(mktemp -d /tmp/v99reg.XXXXXX)
fail=0
for j in 32335871 32335873 32335874 32342371 32342376 32348303 32348308 32257036; do
  f=$(ls $RUN/reports/single-edit-v98*-$j.out 2>/dev/null | head -1)
  m=$(grep -o 'V98B_MODEL=[^ ]*' "$f" | cut -d= -f2); p=$(grep -o 'PROFILE=[^ ]*' "$f" | head -1 | cut -d= -f2)
  for v in old new; do
    d=$OLD; [ $v = new ] && d=$NEW
    PRIDE_AUDIT_MODEL=$m PRIDE_AUDIT_PROFILE=$p PYTHONDONTWRITEBYTECODE=1 python3 $d/audit_v88_single_edit.py --source $SRC --workspace $RUN/results/$j/workspace \
      --trace $RUN/reports/jcode-events-$j.ndjson --stage $RUN/reports/stage-$j.json --install $RUN/reports/skill-install-v88-$j.json \
      --provider $RUN/reports/provider-$j.json --context $RUN/reports/context-audit-$j.json --out $OUT/$v-$j.json > /dev/null 2>&1
  done
  if cmp -s $OUT/old-$j.json $OUT/new-$j.json; then echo "$j SAME $(python3 -c "import json;d=json.load(open('$OUT/new-$j.json'));print(d['problems'] or 'PASS')")"; else echo "$j DIFF"; diff $OUT/old-$j.json $OUT/new-$j.json | head -6; fail=1; fi
done
echo REGRESSION_FAIL=$fail
