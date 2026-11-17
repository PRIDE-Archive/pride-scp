#!/usr/bin/env bash
# Offline proof of the v97d write gate + post_tool_feedback linter with the PINNED jcode binary.
# Usage: run_mock_v97d.sh /path/to/jcode-v0.99.0 OUTDIR
JC=$1; OUT=$2
HERE=$(cd "$(dirname "$0")" && pwd); PKG=$(dirname "$HERE")
[ -x "$JC" ] && [ -n "$OUT" ] && [ ! -e "$OUT" ] || { echo usage_or_exists; exit 2; }
mkdir -p "$OUT/home" "$OUT/jcode" "$OUT/ws/reports" "$OUT/budget"
for f in pre_tool_bash_budget.sh tool_target_paths.py post_tool_report_lint.py pre_tool_transform.py; do cp "$PKG/$f" "$OUT/budget/"; chmod 0555 "$OUT/budget/$f"; done
printf 'legacy v36\n' > "$OUT/ws/reports/JCODE_OUTCOME.md"
mkdir -p "$OUT/ws/evidence" && printf 'a\tb\n' > "$OUT/ws/evidence/ROW_BRANCH_EVIDENCE.tsv"
mkdir -p "$OUT/ws/validation" && printf '{}\n' > "$OUT/ws/validation/LATEST.json"
printf '{"mcpServers":{}}\n' > "$OUT/jcode/mcp.json"
PORT=19$((RANDOM % 900 + 100))
V97C_FINAL_TODO="$HERE/v97c_final_todo.json" python3 "$HERE/mock_v97d_writes.py" "$PORT" "$OUT/requests.jsonl" & MOCK=$!
trap 'kill $MOCK 2>/dev/null' EXIT
sleep 1
export HOME="$OUT/home" JCODE_HOME="$OUT/jcode" JCODE_AUTO_UPDATE=0 JCODE_NO_TELEMETRY=1 JCODE_RUN_MCP=0
"$JC" --no-update provider add --base-url "http://127.0.0.1:$PORT/v1" --model mock --context-window 65536 \
  --no-api-key --auth none --json mockprof > "$OUT/provider-add.json" 2>&1 || { echo PROVIDER_ADD_FAIL; exit 2; }
export JCODE_HOOK_PRE_TOOL="$OUT/budget/pre_tool_bash_budget.sh" JCODE_HOOK_PRE_TOOL_TIMEOUT_MS=10000 \
  PRIDE_BASH_BUDGET_FILE="$OUT/budget/bash_calls" PRIDE_BASH_BUDGET=12 \
  JCODE_HOOK_POST_TOOL_FEEDBACK="$OUT/budget/post_tool_report_lint.py" JCODE_HOOK_POST_TOOL_FEEDBACK_TIMEOUT_MS=5000 \
  JCODE_RUN_AUTO_POKE=1 JCODE_RUN_AUTO_POKE_MAX_TURNS=8 \
  JCODE_HOOK_PRE_TOOL_TRANSFORM="${MOCK_TRANSFORM:-$OUT/budget/pre_tool_transform.py}" PRIDE_TRANSFORM_LOG="$OUT/budget/transform.jsonl"
cd "$OUT/ws" || exit 2
timeout 120 "$JC" --quiet --no-update --no-selfdev --provider-profile mockprof --model mock \
  --tool-profile full run --ndjson "v97d write gate test" > "$OUT/trace.ndjson" 2> "$OUT/stderr.log"
echo "JCODE_RC=$?"
echo "LEGACY_REPORT_UNCHANGED=$( [ "$(cat "$OUT/ws/reports/JCODE_OUTCOME.md")" = 'legacy v36' ] && echo yes || echo NO)"
python3 - "$OUT" <<'PY'
import json,sys
o=sys.argv[1]
ev=[json.loads(l) for l in open(o+'/trace.ndjson')]
w=[e for e in ev if e['type']=='tool_done' and e['name']=='write']
print('WRITE_RESULTS=',[('ERR' if e.get('error') else 'ok', ('blocked' if 'blocked' in str(e.get('error')) else ''), ('LINT_MISSING' if 'is missing these exact' in str(e.get('output')) else ('LINT_OK' if 'markers present' in str(e.get('output')) else '-'))) for e in w])
print('TODO_ERRORS=',[e.get('error') for e in ev if e['type']=='tool_done' and e['name']=='todo' and e.get('error')])
print('READ_ERRORS=',[e.get('error') for e in ev if e['type']=='tool_done' and e['name']=='read' and e.get('error')])
print('BATCH_ERRORS=',[e.get('error') for e in ev if e['type']=='tool_done' and e['name']=='batch' and e.get('error')])
print('BG_ERRORS=',[e.get('error') for e in ev if e['type']=='tool_done' and e['name']=='bg' and e.get('error')], 'BG_CALLS=',sum(e['type']=='tool_done' and e['name']=='bg' for e in ev))
print('EDIT_ERRORS=',[str(e.get('error'))[:90] for e in ev if e['type']=='tool_done' and e['name']=='edit' and e.get('error')], 'EDIT_CALLS=',sum(e['type']=='tool_done' and e['name']=='edit' for e in ev))
print('DONE=',any(e['type']=='done' for e in ev),'POKES=',[e['type'] for e in ev if e['type'].startswith('auto_poke')])
PY
echo TRANSFORM_LOG; cat "$OUT/budget/transform.jsonl" 2>/dev/null
