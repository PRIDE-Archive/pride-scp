#!/usr/bin/env bash
# v97 CPU harness proof on a Codon compute node: SIF jcode v0.99.0 + scripted mock endpoint.
# No model, no science data. Copies only the small mock trace files to reports/.
R=/nfs/research/juan/singj/pride-scp
P=$R/work/jcode_autonomous_v64/PRIDE_SCP_V97_JCODE_NATIVE_COMPLETION_20261116
SIF=$R/containers/jcode/pride-scp-jcode_0185cd743f05.sif
DEST=$R/work/jcode_autonomous_v64/reports/v97_cpu_mock_$SLURM_JOB_ID
T=$(mktemp -d "${TMPDIR:-/tmp}/v97mock-$SLURM_JOB_ID-XXXX") || exit 2
JC=$(singularity exec --cleanenv "$SIF" sh -c 'readlink -f "$(command -v jcode)"')
echo "SIF_JCODE=$JC"
singularity exec --cleanenv --contain --bind "$T:$T" --bind "$P:$P:ro" "$SIF" \
  /usr/bin/env HOME="$T" bash "$P/harness_test/run_mock_harness.sh" "$JC" "$T/run"
rc=$?
mkdir -p "$DEST"
cp "$T/run/trace.ndjson" "$T/run/trace-resume.ndjson" "$T/run/requests.jsonl" "$T/run/facts.json" "$T/run/budget/bash_calls" "$DEST/" 2>/dev/null
rm -rf -- "$T"
echo "V97_CPU_MOCK_RC=$rc"
exit $rc
