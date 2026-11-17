#!/usr/bin/env bash
# Offline proof of the v99 ONE-EDIT path with the PINNED jcode binary + all v98i/v99 hooks, then the v99 audit and scorer.
# Usage: run_mock_v99_edit.sh /path/to/jcode-v0.99.0 OUTDIR
#   MOCK_CONTROL=negative MOCK_PROPOSALS_FILE=<real proposals.tsv>: replay that proposal in the negative workspace.
JC=$1; OUT=$2
HERE=$(cd "$(dirname "$0")" && pwd); PKG=$(dirname "$HERE")
if [ "${MOCK_CONTROL:-positive}" = negative ]; then SRC="$PKG/source/PXD061287_replicate_negative"; EXP="$PKG/hidden_negative/expected_answer.json"
else SRC="$PKG/source/PXD061287_condition_mask"; EXP="$PKG/hidden/expected_answer.json"; fi
[ -x "$JC" ] && [ -n "$OUT" ] && [ ! -e "$OUT" ] || { echo usage_or_exists; exit 2; }
mkdir -p "$OUT/home" "$OUT/jcode" "$OUT/budget" "$OUT/bin"
# The SIF provides `python`; this laptop only has python3. Shim it for the mock only.
ln -s "$(command -v python3)" "$OUT/bin/python"
export PATH="$OUT/bin:$PATH" PYTHONDONTWRITEBYTECODE=1
# Same command text the audit requires; --provenance-only because parse_sdrf is not on this laptop (4-mode check is GPU-only).
export MOCK_VALIDATE="python validate_workspace.py --workspace . --validator /opt/pride-scp/venv/bin/parse_sdrf --provenance-only; printf 'JCODE_VALIDATOR_RETURN_CODE=%s\\n' \"\$?\""
python3 "$PKG/prepare_scratch_v99.py" --workspace "$SRC" --scratch "$OUT/ws" > "$OUT/stage.json" || { echo STAGE_FAIL; cat "$OUT/stage.json"; exit 2; }
cp "$PKG/audit/guard_one_proposal.py" "$OUT/ws/guard_one_proposal.py" && chmod 0444 "$OUT/ws/guard_one_proposal.py"
python3 - "$OUT/stage.json" "$OUT/ws/AGENTS.md" "$OUT/ws/guard_one_proposal.py" <<'PY'
import hashlib,json,sys
from pathlib import Path
p=Path(sys.argv[1]);d=json.loads(p.read_text())
for k,s in (('v88_adapted_agents_sha',sys.argv[2]),('v88_guard_sha',sys.argv[3])): d[k]=hashlib.sha256(Path(s).read_bytes()).hexdigest()
p.write_text(json.dumps(d))
PY
for f in pre_tool_bash_budget.sh tool_target_paths.py post_tool_report_lint.py pre_tool_transform.py; do cp "$PKG/$f" "$OUT/budget/"; chmod 0555 "$OUT/budget/$f"; done
printf '{"mcpServers":{}}\n' > "$OUT/jcode/mcp.json"
PORT=19$((RANDOM % 900 + 100))
EXPECTED_JSON="$EXP" python3 "$HERE/mock_v99_edit.py" "$PORT" & MOCK=$!
trap 'kill $MOCK 2>/dev/null' EXIT
sleep 1
export HOME="$OUT/home" JCODE_HOME="$OUT/jcode" JCODE_AUTO_UPDATE=0 JCODE_NO_TELEMETRY=1 JCODE_RUN_MCP=0
"$JC" --no-update provider add --base-url "http://127.0.0.1:$PORT/v1" --model mock --context-window 65536 \
  --no-api-key --auth none --json mockprof > "$OUT/provider-add.json" 2>&1 || { echo PROVIDER_ADD_FAIL; exit 2; }
export JCODE_HOOK_PRE_TOOL="$OUT/budget/pre_tool_bash_budget.sh" JCODE_HOOK_PRE_TOOL_TIMEOUT_MS=10000 \
  PRIDE_BASH_BUDGET_FILE="$OUT/budget/bash_calls" PRIDE_BASH_BUDGET=12 \
  JCODE_HOOK_POST_TOOL_FEEDBACK="$OUT/budget/post_tool_report_lint.py" JCODE_HOOK_POST_TOOL_FEEDBACK_TIMEOUT_MS=5000 \
  JCODE_RUN_AUTO_POKE=1 JCODE_RUN_AUTO_POKE_MAX_TURNS=8 \
  JCODE_HOOK_PRE_TOOL_TRANSFORM="$OUT/budget/pre_tool_transform.py" PRIDE_TRANSFORM_LOG="$OUT/budget/transform.jsonl"
(cd "$OUT/ws" && timeout 180 "$JC" --quiet --no-update --no-selfdev --provider-profile mockprof --model mock \
  --tool-profile full run --ndjson "v99 edit path test" > "$OUT/trace.ndjson" 2> "$OUT/stderr.log")
echo "JCODE_RC=$?"
python3 - "$OUT" <<'PY'
import json,sys
o=sys.argv[1]
ev=[json.loads(l) for l in open(o+'/trace.ndjson')]
for e in ev:
    if e['type']=='tool_done': print(e['name'], 'ERR' if e.get('error') else 'ok', str(e.get('error') or e.get('output'))[:110].replace('\n',' '))
print('DONE=',any(e['type']=='done' for e in ev))
PY
echo "== v99 audit (mock: provider/context/skill identity not real; expect only those runtime problems)"
printf '{"resolved_provider":"mockprof","selected_model":"mock"}' > "$OUT/provider.json"
printf '{"context_runtime_verified":true,"ollama_allocated_context_tokens":65536}' > "$OUT/context.json"
printf '{}' > "$OUT/install.json"
PRIDE_AUDIT_MODEL=mock PRIDE_AUDIT_PROFILE=mockprof PYTHONDONTWRITEBYTECODE=1 python3 "$PKG/audit/audit_v88_single_edit.py" \
  --source "$SRC" --workspace "$OUT/ws" --trace "$OUT/trace.ndjson" --stage "$OUT/stage.json" \
  --install "$OUT/install.json" --provider "$OUT/provider.json" --context "$OUT/context.json" --out "$OUT/audit.json"
echo "== scorer"
python3 "$PKG/score_step2.py" "$EXP" "$OUT/ws" "$OUT/audit.json"
