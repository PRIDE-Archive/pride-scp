#!/usr/bin/env bash
# Offline harness test of the PINNED jcode v0.99.0 binary with the v97 hook + auto-poke settings.
# Usage: run_mock_harness.sh /path/to/jcode-v0.99.0-binary OUTDIR
JC=$1; OUT=$2
HERE=$(cd "$(dirname "$0")" && pwd); PKG=$(dirname "$HERE")
[ -x "$JC" ] && [ -n "$OUT" ] || { echo usage; exit 2; }
[ -e "$OUT" ] && { echo "OUT exists: $OUT"; exit 2; }
mkdir -p "$OUT/home" "$OUT/jcode" "$OUT/ws" "$OUT/budget"
cp "$PKG/pre_tool_bash_budget.sh" "$OUT/budget/" && chmod 0555 "$OUT/budget/pre_tool_bash_budget.sh"
printf '{"mcpServers":{}}\n' > "$OUT/jcode/mcp.json"
PORT=18$((RANDOM % 900 + 100))
python3 "$HERE/mock_openai.py" "$PORT" "$OUT/requests.jsonl" & MOCK=$!
trap 'kill $MOCK 2>/dev/null' EXIT
sleep 1
export HOME="$OUT/home" JCODE_HOME="$OUT/jcode" JCODE_AUTO_UPDATE=0 JCODE_NO_TELEMETRY=1
"$JC" --no-update provider add --base-url "http://127.0.0.1:$PORT/v1" --model mock \
  --context-window 65536 --no-api-key --auth none --json mockprof > "$OUT/provider-add.json" 2>&1 || { echo PROVIDER_ADD_FAIL; cat "$OUT/provider-add.json"; exit 2; }
export JCODE_HOOK_PRE_TOOL="$OUT/budget/pre_tool_bash_budget.sh" JCODE_HOOK_PRE_TOOL_TIMEOUT_MS=10000 \
  PRIDE_BASH_BUDGET_FILE="$OUT/budget/bash_calls" PRIDE_BASH_BUDGET=12 \
  JCODE_RUN_AUTO_POKE=1 JCODE_RUN_AUTO_POKE_MAX_TURNS=6 JCODE_RUN_MCP=0
cd "$OUT/ws" || exit 2
timeout 180 "$JC" --quiet --no-update --no-selfdev --provider-profile mockprof --model mock \
  --tool-profile full run --ndjson "harness test" > "$OUT/trace.ndjson" 2> "$OUT/stderr.log"
echo "JCODE_RC=$?"
echo "HOOK_COUNTER=$(cat "$OUT/budget/bash_calls" 2>/dev/null)"
python3 "$PKG/v96_v88_diagnose.py" trace "$OUT/trace.ndjson" > "$OUT/facts.json"
python3 - "$OUT" <<'PY'
import json,sys
o=sys.argv[1]
f=json.load(open(o+'/facts.json'))
ev=[json.loads(l) for l in open(o+'/trace.ndjson')]
bash_done=[e for e in ev if e['type']=='tool_done' and e['name']=='bash']
ok=[e for e in bash_done if not e.get('error')]
blocked=[e for e in bash_done if e.get('error')]
print('BASH_TOOL_DONE=',len(bash_done),'OK=',len(ok),'ERRORED=',len(blocked))
print('BLOCK_MSG=',str(blocked[0]['error'])[:200] if blocked else None)
print('BLOCKED_OUTPUT_SAMPLE=',str(blocked[0].get('output'))[:200] if blocked else None)
print('ECHO_13_RAN=',any('BASH_CALL_13' in str(e.get('output','')) and not e.get('error') for e in bash_done))
print('AUTO_POKE_EVENTS=',[e['type'] for e in ev if e['type'].startswith('auto_poke')])
print('TODO_CALLS=',f['todo_tool_calls'],'DONE=',bool(f['done']),'STOP=',f['stop_classification'])
print('V88_AUDIT_STYLE_BASH_COUNT=',f['shell_calls_top_level_bash'])
PY
echo "REQUESTS=$(wc -l < "$OUT/requests.jsonl")"
# Same-job resume check (v97 design): resume the recorded session once.
SID=$(python3 -c 'import json,sys;print(json.loads(open(sys.argv[1]).readline())["session_id"])' "$OUT/trace.ndjson")
timeout 120 "$JC" --quiet --no-update --no-selfdev --provider-profile mockprof --model mock \
  --tool-profile full --resume "$SID" run --ndjson "resume check" > "$OUT/trace-resume.ndjson" 2> "$OUT/stderr-resume.log"
echo "RESUME_RC=$?"
python3 - "$OUT" "$SID" <<'PY'
import json,sys
o,sid=sys.argv[1],sys.argv[2]
first=json.loads(open(o+'/trace-resume.ndjson').readline())
reqs=[json.loads(l) for l in open(o+'/requests.jsonl')]
print('RESUME_SAME_SESSION=',first.get('session_id')==sid)
print('RESUME_REQUEST_MESSAGES=',reqs[-1]['n_messages'],'LAST_USER=',reqs[-1]['last_content'][-40:])
PY
