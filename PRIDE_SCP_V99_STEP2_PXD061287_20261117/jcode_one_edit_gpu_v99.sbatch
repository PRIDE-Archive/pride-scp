#!/usr/bin/env bash
# PRIDE-SCP v99c: step-2b negative control job 32563647 applied an unsupported biological-replicate edit inferred from
#   the 'Trop2' sample-ID prefix, citing a CSV line that names the sample but not the value; the guard and v88 audit
#   passed it. Guard now also requires the quote to state the new value as a delimited token (blocks that ledger row and
#   the value-less quote of 32538893; the 5 full-line correct edits still pass). AGENTS addendum states the rule.
# PRIDE-SCP v99b: canary 32490425 abstained without comparing the candidate to the author sample sheet (it only chased the
#   validator-flagged isolation-protocol column, correctly refusing it). FOURTH now adds GENERIC curation guidance: compare
#   candidate rows against row-level author evidence for every covered column. No row, column or value is named.
# PRIDE-SCP v99 STEP 2 = v98i harness on a POSITIVE control: PXD061287 with ONE masked cell (characteristics[condition],
#   data row 42) whose value is stated row-specifically in the author-deposited evidence/metadata_PRIDE.csv. The agent must
#   find, propose, guard, apply (unchanged original editor) and re-validate exactly that one cell. Changes vs v98i: source
#   workspace + stager (v99 copies, SHA-locked), guard/audit read a per-accession contract (PXD041388 contract reproduces
#   v88 byte-identically on 8 saved runs), primer physical reference for PXD061287. Model fixed to 27b-t02.
#   The expected answer lives in hidden/ on NFS, which the contained agent cannot see.
# PRIDE-SCP v98i = v98h (27b at temperature 0.2) + transform repairs two v98h edit shapes (stray-quote keys
#   'new_string"'; file_path only inside edits[0]); both logged, content never invented. No science rule change.
# PRIDE-SCP v98h = v98g harness UNCHANGED; one variable: PRIDE_MODEL=27b-t02 runs qwen3.6:27b with Ollama
#   temperature 0.2 (model default params blob: temperature 1, top_k 20, top_p 0.95). A derived local tag is built
#   in-job with `ollama create` from the same weights (FROM qwen3.6:27b + PARAMETER temperature 0.2). No download.
# PRIDE-SCP v98g = v98f + addendum: one tool at a time (no batch/bg), list args are real arrays, write needs
#   file_path+content (v98f 27b: 3 malformed string arrays, 2 stray bg waits, 1 write without content). Transform maps
#   any bg call to the no-op action=list (logged). No science rule change.
# PRIDE-SCP v98f = v98e + transform: batch tool_calls strings decoded with raw_decode (valid JSON + trailing junk,
#   27b 32269509) and todo status superseded->cancelled (9b 32269511). Logged; no science rule change.
# PRIDE-SCP v98e = v98d + (a) the AGENTS.md V88 addendum lists the exact evidence/ and validation/ file names
#   (guessed names = 8 of 24 tool errors in v98c/d); (b) transform repairs batch tool_calls sent as a JSON string or
#   with nested "parameters", and numeric strings in read line arguments. Logged; no science rule change.
# PRIDE-SCP v98d = v98c + (a) pre_tool hook enforces the existing v88 rule: apply_evidence_edits.py runs only after
#   guard_one_proposal.py PASS (9b 32113633 ran it unguarded); (b) transform drops optional todo `goals` (bad enums,
#   4 errors in v98c 27b) and fills missing todo priority. All logged; no science rule change.
# PRIDE-SCP v98c = v98b + three harness fixes from v98b traces (jobs 32078428-39), no science rule change:
#  (1) primer no longer asks for 'apply_evidence_edits.py --help' (the unchanged audit flags ANY editor call in an
#      abstention: 4/6 v98b runs); read its source instead. (2) the superseded-report / bash-budget / no-editor lines
#      move into the AGENTS.md V88 addendum, which is in the system prompt and survives compaction (first legacy write
#      came after a compaction in 9/10 runs). (3) transform hook repairs todo JSON-as-string and fills a missing
#      completion_confidence from the model's own validated/verified confidence (logged).
# PRIDE-SCP v98b = v97f harness, model selectable for an A/B (PRIDE_MODEL=9b|27b at sbatch time).
# Everything else is byte-identical to v97f except: runtime free Ollama port, larger timeouts, and the
# v88/v74 audits run from audit/ copies whose ONLY change is MODEL/PROFILE read from env (default = v88 values).
# PRIDE-SCP v97f = v97e + native pre_tool block of web tools the task forbids (websearch, webfetch, open, browser;
# 32000170 called websearch/open). jcode v0.99.0 --disabled-tools turns such a call into a FATAL run error
# (mock proof), so the recoverable pre_tool block is used instead. Primer: AGENTS.md v36 report names are superseded.
# PRIDE-SCP v97e = v97d + native pre_tool_transform (logged mechanical repair of todo confidence enums and
# evidence/ read paths) + a per-job Ollama port (v97d jobs 31985951/53 collided on fixed 11434).
# PRIDE-SCP v97d = v97c + native pre_tool WRITE allow-list (only the two outputs the v88 task already permits)
# and a native post_tool_feedback report linter (prints missing exact markers to the model). No new science rule.
# PRIDE-SCP v97c = v97b + strict todo field values and an exact final-state todo example (job 31921936 findings).
# PRIDE-SCP v97b = v97 + fixes from GPU job 31896314 (v97): todo schema example, completion_confidence
# so the native confidence poke ends, larger timeout, and a fixed (not regex-scraped) Ollama context proof file.
# PRIDE-SCP v97 = v88 + native-completion harness fixes from the v96 trace diagnosis.
# Same model, skill, validator, guard, audit, source lock and 12-bash policy as v88.
# Changes: correct NFS root; native pre_tool hook enforces the existing 12 bash cap;
# todo-driven native auto-poke; exact outcome template; one same-job resume only if the
# deterministic report-completeness check fails. No new scientific rule. No edit is applied by the launcher.
# PRIDE-SCP v88: single science-supported SDRF edit or explicit abstention in disposable scratch.
# JCode controls evidence/tools/edit/validate/retry. This script supplies the runtime
# and executes an independent post-run gate. No scientific publication is permitted.
ROOT='/nfs/research/juan/singj/pride-scp'
V97="$ROOT/work/jcode_autonomous_v64/PRIDE_SCP_V99_STEP2_PXD061287_20261117"
case "${PRIDE_CONTROL:-positive}" in
  positive) SOURCE="$V97/source/PXD061287_condition_mask" ;;
  negative) SOURCE="$V97/source/PXD061287_replicate_negative" ;;  # step 2b: identical prompt, unsupported masked cell
  *) echo "V99=BLOCKED_UNKNOWN_CONTROL ${PRIDE_CONTROL}"; exit 2 ;;
esac
RUN="$ROOT/work/jcode_autonomous_v64"
SCRIPTS="$RUN/PRIDE_SCP_V64_JCODE_AUTONOMOUS_CODON_20261023"
V69="$RUN/PRIDE_SCP_V69_JCODE_CONTEXT_AND_DOMAIN_PROOF_20261024"
V74="$RUN/PRIDE_SCP_V74_JCODE_64K_SCIENCE_20261025"
V88="$RUN/PRIDE_SCP_V88_JCODE_SINGLE_EDIT_PILOT_20261101"
PROFILE="pride_ollama_64k_v88"
CONTEXT=65536
SIF="$ROOT/containers/jcode/pride-scp-jcode_0185cd743f05.sif"
SIF_SHA='d504ace13556b1176198981fa47f87ca2230c0e6503485bebdfb86527baf1fba'
case "${PRIDE_MODEL:-9b}" in
  9b)  MODEL_SOURCE="$ROOT/models/ollama-qwen3.5-9b";  MODEL_TAG='qwen3.5:9b';  PROFILE='pride_ollama_64k_v88' ;;
  27b) MODEL_SOURCE="$ROOT/models/ollama-qwen3.6-27b"; MODEL_TAG='qwen3.6:27b'; PROFILE='pride_ollama_64k_v98b_27b' ;;
  27b-t02) MODEL_SOURCE="$ROOT/models/ollama-qwen3.6-27b"; MODEL_TAG='qwen3.6:27b-t02'; PROFILE='pride_ollama_64k_v98h_27b_t02' ;;
  *) echo "V98B=BLOCKED_UNKNOWN_MODEL ${PRIDE_MODEL}"; exit 2 ;;
esac
export PRIDE_AUDIT_MODEL="$MODEL_TAG" PRIDE_AUDIT_PROFILE="$PROFILE"
echo "V98B_MODEL=$MODEL_TAG PROFILE=$PROFILE"
ONTOLOGY_SOURCE="$ROOT/work/jcode_science_v50/ontologies"

run() {
  local rc=0 output_rc=0 independent_rc=99 jcode_rc=99
  if [ -z "${SLURM_JOB_ID:-}" ]; then echo 'AUTONOMOUS=BLOCKED NO_SLURM'; return 2; fi
  # Lock the verified 64K full-science launcher used as a base.
  if ! printf '%s  %s\n' '1e6de91ea1e547c7e651a6068e682ea019dd9640b1eac3c3388de3408ca0ad7f' \
      "$V74/jcode_autonomous_gpu_v74.sbatch" | sha256sum -c -; then
    echo 'V88=BLOCKED_V74_LAUNCHER_CHANGED'; return 2
  fi
  # Freeze the last proven scientific launcher/audit. This version only changes
  # the model context configuration and adds a context allocation audit.
  if ! printf '%s  %s\n' '4b318f48d7fee0b3a66d4f0f618abe16a164de9790763f93a72d302bbcb6f63f' \
      "$V69/jcode_autonomous_gpu_v69.sbatch" | sha256sum -c -; then
    echo 'AUTONOMOUS=BLOCKED V69_LAUNCHER_CHANGED'; return 2
  fi
  if ! printf '%s  %s\n' '11ed6b320f509c2dd5a270a4097ecf40c13a86689a649008964fc13fd5ed4069' \
      "$V69/audit_native_domain.py" | sha256sum -c -; then
    echo 'AUTONOMOUS=BLOCKED V69_NATIVE_AUDIT_CHANGED'; return 2
  fi
  if ! printf '%s  %s\n' '5226e5010f53e5ca8485e24a6d38667d28a1bc65cc77330e9a16fb9b6266932e' \
      "$V74/audit_context64_science.py" | sha256sum -c -; then
    echo 'AUTONOMOUS=BLOCKED CONTEXT_AUDIT_CHANGED'; return 2
  fi
  # Refuse an unexpected v66 base. Preserve its established DNS/isolation policy.
  if ! printf '%s  %s\n' '20b0e4971ee2bfbf09c9cff839fcca5822b531741a1b3b351b76c6c41679f80a' \
      "$RUN/PRIDE_SCP_V66_JCODE_LOCALHOST_DNS_FIX_20261024/jcode_autonomous_gpu_v66.sbatch" | sha256sum -c -; then
    echo 'AUTONOMOUS=BLOCKED V66_SOURCE_CHANGED'; return 2
  fi
  if [ ! -s "$V69/audit_native_domain.py" ]; then
    echo 'AUTONOMOUS=BLOCKED V69_AUDIT_MISSING'; return 2
  fi
  # Lock the original v64 domain runtime and audit tools for this targeted change.
  if ! printf '%s  %s\n' 'ee877621b24d8c3f9533756a0bff4c5f7f602c45d6c711270508a897266ae122' "$SCRIPTS/jcode_autonomous_gpu.sbatch" | sha256sum -c -; then
    echo 'AUTONOMOUS=BLOCKED ORIGINAL_V64_SCRIPT_CHANGED'; return 2
  fi
  if [ ! -s "$SIF" ] || ! printf '%s  %s\n' "$SIF_SHA" "$SIF" | sha256sum -c -; then
    echo 'AUTONOMOUS=BLOCKED SIF_SHA'; return 2
  fi
  if [ ! -d "$MODEL_SOURCE/manifests" ] || [ ! -d "$MODEL_SOURCE/blobs" ] || [ ! -d "$ONTOLOGY_SOURCE" ]; then
    echo 'AUTONOMOUS=BLOCKED MODEL_OR_ONTOLOGY'; return 2
  fi
  if ! command -v singularity >/dev/null || ! command -v curl >/dev/null || ! command -v nvidia-smi >/dev/null; then
    echo 'AUTONOMOUS=BLOCKED MISSING_TOOLS'; return 2
  fi
  if ! nvidia-smi -L; then echo 'AUTONOMOUS=BLOCKED GPU'; return 2; fi
  local scratch_fs base free need
  base="${SLURM_TMPDIR:-${TMPDIR:-/tmp}}"
  scratch_fs=$(stat -f -c %T "$base" 2>/dev/null)
  case "$scratch_fs" in ext2/ext3|ext4|xfs|tmpfs|overlayfs|btrfs|zfs) ;; *)
    echo "AUTONOMOUS=BLOCKED SCRATCH_FS=$scratch_fs"; return 2;; esac
  TEMP=$(mktemp -d "$base/pride-jcode-mapping-v88-${SLURM_JOB_ID}-XXXXXXXX") || return 2
  # Cleanup must restore write access to read-only staged evidence so rm can work.
  trap 'kill "${SERVER_PID:-}" >/dev/null 2>&1 || true; if [ -n "${SERVER_PID:-}" ]; then wait "$SERVER_PID" 2>/dev/null || true; fi; if [ -n "${TEMP:-}" ] && [ -d "$TEMP" ]; then chmod -R u+rwX "$TEMP" 2>/dev/null || true; rm -rf -- "$TEMP"; fi' RETURN
  mkdir -p "$TEMP/home" "$TEMP/jcode" "$TEMP/models" "$TEMP/xdg_cache/sdrf-pipelines/ontologies"
  if ! (cd "$V97" && grep ' prepare_scratch_v99.py$' SHA256SUMS | sha256sum -c -) || ! python3 "$V97/prepare_scratch_v99.py" --workspace "$SOURCE" \
       --scratch "$TEMP/workspace" > "$RUN/reports/stage-${SLURM_JOB_ID}.json"; then
    echo 'AUTONOMOUS=BLOCKED STAGING'; return 2
  fi
  echo 'SCRATCH_WORKSPACE=PASS'
  # Install a deterministic, non-agent proposal preflight tool into scratch.
  # JCode chooses the science and calls this ordinary domain tool itself.
  local guard_source="$V97/audit/guard_one_proposal.py"
  if ! (cd "$V97" && grep ' audit/guard_one_proposal.py$' SHA256SUMS | sha256sum -c -); then
    echo 'V88=BLOCKED_GUARD_SHA'; return 2
  fi
  if ! cp "$guard_source" "$TEMP/workspace/guard_one_proposal.py"; then
    echo 'V88=BLOCKED_GUARD_STAGE'; return 2
  fi
  chmod 0444 "$TEMP/workspace/guard_one_proposal.py"
  # Original AGENTS.md is frozen. This disposable Codon addendum narrows its
  # earlier multi-edit scope to this one-edit/abstention experiment.
  cat >> "$TEMP/workspace/AGENTS.md" <<'V88_SCOPE'

## V88 scoped pilot: maximum one evidence-backed cell change
- This is a disposable skill-guided one-edit OR abstain experiment.
- The V88 scope overrides earlier TASK/AGENTS instructions that discuss batches or four rounds.
- Do not import or reuse any historic proposals.
- JCode is the only scientific agent: inspect evidence, choose target or abstain, call tools and review results.
- Before applying ANY proposal, run `python guard_one_proposal.py --workspace . --proposals proposals.tsv`. Only after it prints `V88_ONE_PROPOSAL_PREFLIGHT=PASS` can you invoke the unchanged `python apply_evidence_edits.py --workspace . --proposals proposals.tsv`.
- Do not directly edit candidate.sdrf.tsv, the ledger, or any protected file. Never change known organism values. Never change the RAW/source/assay/URI maps or cleavage columns 17/18.
- Only an exact authoritative quote naming the target RAW or source can support this strict pilot; otherwise abstain without a proposals file.
- The quote must also contain the new value itself as a separate token. A value derived from a sample-ID or filename pattern, or from other rows, is not evidence; the guard blocks it (EVIDENCE_QUOTE_DOES_NOT_STATE_NEW_VALUE) and you must then abstain, not retry.
- A successful parser or guard does not authorize a biological conclusion or PRIDE submission.
- Do not write files besides the one outcome report and proposals.tsv (only if an edit is justified and passes the guard). No internet or source downloads.
- The only report is reports/V88_SINGLE_EDIT_OUTCOME.md. Earlier steps that name reports/JCODE_OUTCOME.md, reports/UNRESOLVED.md or evidence/new/ are SUPERSEDED; put unresolved questions inside the V88 report. Writes to any other file are blocked.
- Never execute apply_evidence_edits.py (not even --help) unless guard_one_proposal.py printed V88_ONE_PROPOSAL_PREFLIGHT=PASS in this session. To learn its interface, use the read tool on apply_evidence_edits.py and change_ledger.tsv.
- Bash is limited to 12 calls for the whole run (later calls are blocked and count as failures). Use the read tool for files; do not repeat finished validation after a context summary.
V88_SCOPE
  # v98e: exact file names from THIS workspace (v98c/d: 8 of 24 tool errors were guessed names). Before the SHA below.
  { printf -- '- Exact evidence files (no others exist): %s\n' "$(cd "$TEMP/workspace" && find evidence -type f | sort | tr '\n' ' ')"
    printf -- '- Validator outputs are validation/LATEST.json plus validation/{base,single-cell}.{structural,ontology}.log (exact case). Tool names: read, write, edit, bash, ls, agentgrep, todo, skill_manage. Call ONE tool at a time: do not use batch or bg (no background tasks exist; bash returns when finished). Every tool argument that is a list (todos) must be a real JSON array, never a quoted string. The write tool always needs both file_path and content.\n'
  } >> "$TEMP/workspace/AGENTS.md"
  python3 - "$RUN/reports/stage-${SLURM_JOB_ID}.json" "$TEMP/workspace/AGENTS.md" "$TEMP/workspace/guard_one_proposal.py" <<'PY_V88_STAGE'
import hashlib,json,sys
from pathlib import Path
p=Path(sys.argv[1]);d=json.loads(p.read_text(encoding='utf-8'))
for key,src in [('v88_adapted_agents_sha',sys.argv[2]),('v88_guard_sha',sys.argv[3])]:
    d[key]=hashlib.sha256(Path(src).read_bytes()).hexdigest()
p.write_text(json.dumps(d,indent=2)+'\n',encoding='utf-8')
PY_V88_STAGE
  echo 'V88_ONE_EDIT_GUARD_STAGED=PASS'
  if ! cp -a "$ONTOLOGY_SOURCE/." "$TEMP/xdg_cache/sdrf-pipelines/ontologies/"; then
    echo 'AUTONOMOUS=BLOCKED ONTOLOGY_COPY'; return 2
  fi
  need=$(du -sk "$MODEL_SOURCE" | awk '{print $1}')
  free=$(df -Pk "$TEMP" | awk 'END {print $4}')
  if [ "$free" -lt "$((need + 4194304))" ]; then
    echo "AUTONOMOUS=BLOCKED SCRATCH_SPACE need_model_kib=$need available_kib=$free"; return 2
  fi
  if command -v rsync >/dev/null; then
    if ! rsync -a "$MODEL_SOURCE/" "$TEMP/models/"; then echo 'AUTONOMOUS=BLOCKED MODEL_COPY'; return 2; fi
  else
    if ! cp -a "$MODEL_SOURCE/." "$TEMP/models/"; then echo 'AUTONOMOUS=BLOCKED MODEL_COPY'; return 2; fi
  fi
  # Verify and stage the exact upstream SDRF skill used in v80. Never fetch HEAD.
  local stage_tool="$RUN/PRIDE_SCP_V79_OFFLINE_BIGBIO_SKILL_BOOTSTRAP_20261026/verify_and_stage_skill.py"
  local skill_bundle="$RUN/inputs/bigbio-sdrf-skills-v79.tar.gz"
  if ! printf '%s  %s\n' '976fd14e45f88c15df52fc15cd73fc3b91652909d8daea1610e63d18ebd0976a' "$stage_tool" | sha256sum -c -; then
    echo 'V88=BLOCKED_SKILL_STAGER_CHANGED'; return 2
  fi
  if ! (cd "$RUN/inputs" && sha256sum -c bigbio-sdrf-skills-v79.tar.gz.sha256); then
    echo 'V88=BLOCKED_SKILL_ARCHIVE_SHA'; return 2
  fi
  if ! python3 "$stage_tool" --bundle "$skill_bundle" --scratch "$TEMP" \
    > "$RUN/reports/skill-install-v88-${SLURM_JOB_ID}.json"; then
    echo 'V88=BLOCKED_SKILL_INSTALL'; return 2
  fi
  if ! python3 - "$RUN/reports/skill-install-v88-${SLURM_JOB_ID}.json" <<'PY_SKILL_SOURCE'
import json,sys
r=json.load(open(sys.argv[1],encoding='utf-8'))
assert r['upstream_commit']=='1ea3d2fa3eb3517c74e0f35c283c8cd62e46ed42'
assert r['spec_submodule_commit']=='dc9be283dd1d7eb1ae6128d3cbbbd890208da73a'
assert r['source_manifest_sha256']=='778959ab694ccdac8d55e6151b1d1652f4c1c68e814c4bb2a62d9fdffeb6bd57'
assert r['jcode_home_skill_manifest_exists'] and r['official_skill_manifest_exists'] and r['spec_term_table_exists']
PY_SKILL_SOURCE
  then echo 'V88=BLOCKED_SKILL_IDENTITY'; return 2; fi
  echo 'V88_SKILL_SOURCE_LOCK=PASS'
  printf '{"mcpServers":{}}\n' > "$TEMP/jcode/mcp.json"
  # v97: stage the native bash-budget hook and v96 completion check outside the workspace.
  mkdir -p "$TEMP/budget"
  local f
  for f in pre_tool_bash_budget.sh tool_target_paths.py post_tool_report_lint.py pre_tool_transform.py v96_v88_diagnose.py v97_budget_report.py; do
    if ! (cd "$V97" && grep " $f\$" SHA256SUMS | sha256sum -c -); then echo "V97=BLOCKED_SHA:$f"; return 2; fi
    cp "$V97/$f" "$TEMP/budget/$f" && chmod 0555 "$TEMP/budget/$f" || { echo "V97=BLOCKED_STAGE:$f"; return 2; }
  done
  echo 'V97_HOOK_AND_CHECK_STAGED=PASS'
  # The built-in JCode Ollama provider connects to localhost:11434.
  # --contain can omit the localhost entry from /etc/hosts. Expose only this
  # single loopback mapping, not the host's full /etc/hosts file.
  local host environment hostsfile
  hostsfile="$TEMP/localhost.hosts"
  if ! printf '127.0.0.1 localhost\n' > "$hostsfile"; then
    echo 'AUTONOMOUS=BLOCKED LOCALHOST_HOSTFILE'; return 2
  fi
  chmod 0444 "$hostsfile"
  # v98b: runtime free port (v97f derived port once hit an unrelated busy port).
  local port
  port=$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1]);s.close()') || return 2
  host="127.0.0.1:$port"
  if curl --silent --fail --max-time 2 "http://$host/api/version" >/dev/null; then
    echo 'AUTONOMOUS=BLOCKED OLLAMA_PORT_ALREADY_BOUND'; return 2
  fi
  environment="JCODE_HOME=$TEMP/jcode,CLAUDE_PLUGIN_ROOT=$TEMP/sdrf-skills,OLLAMA_MODELS=$TEMP/models,OLLAMA_HOST=$host,OLLAMA_NO_CLOUD=1,OLLAMA_KEEP_ALIVE=10m,OLLAMA_CONTEXT_LENGTH=$CONTEXT,OLLAMA_NUM_PARALLEL=1,PYTHONDONTWRITEBYTECODE=1,JCODE_AUTO_UPDATE=0,JCODE_NO_TELEMETRY=1,XDG_CACHE_HOME=$TEMP/xdg_cache,JCODE_HOOK_PRE_TOOL=$TEMP/budget/pre_tool_bash_budget.sh,JCODE_HOOK_PRE_TOOL_TIMEOUT_MS=10000,PRIDE_BASH_BUDGET_FILE=$TEMP/budget/bash_calls,PRIDE_BASH_BUDGET=12,JCODE_RUN_AUTO_POKE=1,JCODE_RUN_AUTO_POKE_MAX_TURNS=8,JCODE_HOOK_POST_TOOL_FEEDBACK=$TEMP/budget/post_tool_report_lint.py,JCODE_HOOK_POST_TOOL_FEEDBACK_TIMEOUT_MS=5000,JCODE_HOOK_PRE_TOOL_TRANSFORM=$TEMP/budget/pre_tool_transform.py,JCODE_HOOK_PRE_TOOL_TRANSFORM_TIMEOUT_MS=5000,PRIDE_TRANSFORM_LOG=$TEMP/budget/transform.jsonl,PRIDE_OLLAMA_PORT=$port"
  local -a server=(singularity exec --nv --no-home --cleanenv --bind "$TEMP:$TEMP" --env "$environment" "$SIF" /usr/bin/env "HOME=$TEMP/home")
  # Keep server settings aligned with successful v54 and v62 GPU smoke.
  "${server[@]}" ollama serve > "$RUN/reports/ollama-${SLURM_JOB_ID}.log" 2>&1 &
  SERVER_PID=$!
  local ready=0
  for I in $(seq 1 90); do
    if curl --silent --fail "http://$host/api/version" >/dev/null; then ready=1; break; fi
    if ! kill -0 "$SERVER_PID" 2>/dev/null; then break; fi
    sleep 2
  done
  if [ "$ready" -ne 1 ]; then
    echo 'AUTONOMOUS=BLOCKED OLLAMA_START'; tail -n 80 "$RUN/reports/ollama-${SLURM_JOB_ID}.log"; return 2
  fi
  echo 'OLLAMA_SERVER=PASS'
  local -a agent=(singularity exec --nv --contain --no-home --cleanenv \
    --no-mount home,cwd,hostfs,bind-paths --pwd "$TEMP/workspace" \
    --bind "$TEMP:$TEMP" --bind "$hostsfile:/etc/hosts:ro" --env "$environment" "$SIF" /usr/bin/env "HOME=$TEMP/home")
  # The full-native-tools JCode run is permitted ONLY if the protected NFS root
  # and original Codon home cannot be opened from the agent mount namespace.
  if ! "${agent[@]}" /bin/sh -c 'test -w "$HOME" && test -r candidate.original.sdrf.tsv && test -d "$XDG_CACHE_HOME/sdrf-pipelines/ontologies" && test ! -e "/nfs/research/juan/singj/pride-scp" && test ! -e "/nfs/research/juan/DIA/singj/pride-scp" && test ! -e "/homes/sing/.ssh"'; then
    echo 'AUTONOMOUS=BLOCKED AGENT_FILESYSTEM_ISOLATION'; return 2
  fi
  if ! "${agent[@]}" /bin/sh -c 'test -s "$JCODE_HOME/skills/sdrf-annotate/SKILL.md" && test -s "$HOME/.jcode/skills/sdrf-annotate/SKILL.md" && test -s "$CLAUDE_PLUGIN_ROOT/spec/sdrf-proteomics/TERMS.tsv"'; then
    echo 'V88=BLOCKED_SKILL_INVISIBLE'; return 2
  fi
  echo 'V88_SKILL_FILES_VISIBLE=PASS'
  # v97d: prove the hook allows non-bash, counts bash, blocks at the cap, and gates writes, inside the SIF.
  if ! "${agent[@]}" /bin/sh -c 'd=$(mktemp -d) && export PRIDE_BASH_BUDGET_FILE=$d/n PRIDE_BASH_BUDGET=2 && echo "{}" | JCODE_HOOK_TOOL_NAME=read sh "$JCODE_HOOK_PRE_TOOL" && echo "{\"command\":\"ls\"}" | JCODE_HOOK_TOOL_NAME=bash sh "$JCODE_HOOK_PRE_TOOL" && echo "{\"command\":\"ls\"}" | JCODE_HOOK_TOOL_NAME=bash sh "$JCODE_HOOK_PRE_TOOL" && ! echo "{\"command\":\"ls\"}" | JCODE_HOOK_TOOL_NAME=bash sh "$JCODE_HOOK_PRE_TOOL" 2>/dev/null && echo "{\"file_path\":\"reports/V88_SINGLE_EDIT_OUTCOME.md\",\"content\":\"evidence/projects.json\"}" | JCODE_HOOK_TOOL_NAME=write sh "$JCODE_HOOK_PRE_TOOL" && ! echo "{\"file_path\":\"reports/JCODE_OUTCOME.md\"}" | JCODE_HOOK_TOOL_NAME=write sh "$JCODE_HOOK_PRE_TOOL" 2>/dev/null && rm -rf "$d"' ; then
    echo 'V97=BLOCKED_HOOK_SELFTEST'; return 2
  fi
  echo 'V97_HOOK_SELFTEST_IN_SIF=PASS'
  echo 'AGENT_FILESYSTEM_PREFLIGHT=PASS'
  # Confirm that this *same* contained agent sees the local Ollama endpoint,
  # before allowing a JCode request or any native scientific tool execution.
  # The earlier v64 agent could open scratch data but could not resolve localhost.
  if ! "${agent[@]}" python - <<'PY_JCODE_LOCALHOST'
import json
import os
import socket
import urllib.request
port = int(os.environ['PRIDE_OLLAMA_PORT'])
addresses = socket.getaddrinfo('localhost', port, family=socket.AF_INET,
                               type=socket.SOCK_STREAM)
assert any(a[4][0] == '127.0.0.1' for a in addresses), addresses
with urllib.request.urlopen(f'http://localhost:{port}/api/version', timeout=8) as response:
    data = json.load(response)
    assert response.status == 200 and data.get('version'), data
print('JCODE_LOCALHOST_DNS=PASS')
print('JCODE_LOCALHOST_OLLAMA_API=PASS')
PY_JCODE_LOCALHOST
  then
    echo 'AUTONOMOUS=BLOCKED JCODE_LOCALHOST_RESOLUTION_OR_API'; return 2
  fi
  if ! "${agent[@]}" python - <<'PY'
from sdrf_pipelines.ols.ols import OLS_AVAILABLE, ONTOLOGY_POOCH, ONTOLOGY_FILES
from pathlib import Path
import importlib.metadata as md
assert md.version('sdrf-pipelines') == '0.1.6'
assert OLS_AVAILABLE and ONTOLOGY_POOCH is not None
assert len(ONTOLOGY_FILES) == 18
assert all((Path(ONTOLOGY_POOCH.path) / f).is_file() for f in ONTOLOGY_FILES)
print('ONTOLOGY_CACHE_18=PASS')
PY
  then echo 'AUTONOMOUS=BLOCKED ONTOLOGY_RUNTIME'; return 2; fi
  if ! "${agent[@]}" /bin/sh -c 'command -v parse_sdrf && command -v jcode && command -v python'; then
    echo 'AUTONOMOUS=BLOCKED AGENT_TOOL_BINARIES'; return 2
  fi
  if [ "$MODEL_TAG" = 'qwen3.6:27b-t02' ]; then
    printf 'FROM qwen3.6:27b\nPARAMETER temperature 0.2\n' > "$TEMP/Modelfile.t02"
    if ! timeout 300s "${agent[@]}" ollama create qwen3.6:27b-t02 -f "$TEMP/Modelfile.t02" > "$RUN/reports/ollama-create-${SLURM_JOB_ID}.log" 2>&1; then
      echo 'AUTONOMOUS=BLOCKED OLLAMA_CREATE_T02'; return 2
    fi
    "${agent[@]}" ollama show qwen3.6:27b-t02 --parameters > "$RUN/reports/ollama-params-${SLURM_JOB_ID}.txt" 2>&1
    grep -q 'temperature *0.2' "$RUN/reports/ollama-params-${SLURM_JOB_ID}.txt" || { echo 'AUTONOMOUS=BLOCKED T02_PARAM_NOT_SET'; return 2; }
    echo 'V98H_T02_MODEL=PASS'
  fi
  if ! "${agent[@]}" ollama list | awk -v t="$MODEL_TAG" 'NR>1 && $1==t {yes=1} END {exit !yes}'; then
    echo 'AUTONOMOUS=BLOCKED SELECTED_MODEL_NOT_INSTALLED'; return 2
  fi
  # JCode's direct Ollama provider used a small effective context. The
  # named profile is supported by the pinned CLI (CPU 7987670, GPU 8199934).
  # Profile storage is scratch-local and never shared globally.
  if ! timeout 45s "${agent[@]}" jcode --no-update provider add \
      --base-url "http://$host/v1" --model "$MODEL_TAG" \
      --context-window "$CONTEXT" --no-api-key --auth none --json "$PROFILE" \
      > "$RUN/reports/provider-setup-${SLURM_JOB_ID}.json" 2>&1; then
    echo 'AUTONOMOUS=BLOCKED JCODE_64K_PROFILE_SETUP'; return 2
  fi
  if ! timeout 30s "${agent[@]}" jcode --quiet --no-update --no-selfdev \
      --provider-profile "$PROFILE" provider current --json \
      > "$RUN/reports/provider-${SLURM_JOB_ID}.json"; then
    echo 'AUTONOMOUS=BLOCKED JCODE_64K_PROFILE_RESOLVE'; return 2
  fi
  if ! python3 - "$RUN/reports/provider-${SLURM_JOB_ID}.json" "$PROFILE" "$MODEL_TAG" <<'PY'
import json,sys
r=json.load(open(sys.argv[1],encoding='utf-8'))
assert r.get('resolved_provider') == sys.argv[2], r
assert r.get('selected_model') == sys.argv[3], r
PY
  then echo 'AUTONOMOUS=BLOCKED PROVIDER_SUBSTITUTION'; return 2; fi
  if ! grep -R --include='*.toml' -q '65536' "$TEMP/jcode"; then
    echo 'AUTONOMOUS=BLOCKED PROFILE_CONTEXT_NOT_SAVED'; return 2
  fi
  echo 'JCODE_PROVIDER_SELECTION=PASS'
  echo 'JCODE_PROFILE_CONTEXT_65536=PASS'
  # Single full-harness session. No external planning or edit/validate orchestration.
  # Full native JCode toolset; JCode controls scientific tool calls.
  local trace="$RUN/reports/jcode-events-${SLURM_JOB_ID}.ndjson"
  # The original TASK.md remains SHA-locked. This is a runtime task primer,
  # not an external agent planning loop. It asks JCode to inspect and validate
  # with its own tools, without loading the entire ~50K-character files.json.
  local priority_prompt
  priority_prompt=$(cat <<'JCODE_TASK_PRIMER'
You are JCode, the only scientific agent for a PXD061287 ONE evidence-backed SDRF edit OR ABSTENTION pilot. You own evidence inspection, scientific reasoning, native tool calls, validation and error review. This experiment is in disposable scratch, not production.
BEFORE anything else, call the native todo tool ONCE with exactly this shape (string values only; priority is "high"; status is pending, in_progress, completed or cancelled):
{"todos":[{"id":"s1","content":"FIRST load skill","status":"in_progress","priority":"high","confidence":"plausible"},{"id":"s2","content":"SECOND validator","status":"pending","priority":"high","confidence":"plausible"},{"id":"s3","content":"THIRD inspect","status":"pending","priority":"high","confidence":"plausible"},{"id":"s4","content":"FOURTH one cell or abstain","status":"pending","priority":"high","confidence":"plausible"},{"id":"s5","content":"FIFTH guard and edit","status":"pending","priority":"high","confidence":"plausible"},{"id":"s6","content":"SIXTH outcome report","status":"pending","priority":"high","confidence":"plausible"}]}
To change status later, call the todo tool again with the FULL list of all six todos (same id and content on every item; this jcode version has no partial update).
Field values are strict. "status" is one of: pending, in_progress, completed, cancelled. "confidence" and "completion_confidence" are ONLY one of: speculative, plausible, validated, verified. Never put completed or cancelled in a confidence field; that call fails.
When you abstain, the final todo call is exactly this (keep it unchanged):
{"todos":[{"id":"s1","content":"FIRST load skill","status":"completed","priority":"high","confidence":"plausible","completion_confidence":"validated"},{"id":"s2","content":"SECOND validator","status":"completed","priority":"high","confidence":"plausible","completion_confidence":"validated"},{"id":"s3","content":"THIRD inspect","status":"completed","priority":"high","confidence":"plausible","completion_confidence":"validated"},{"id":"s4","content":"FOURTH one cell or abstain","status":"completed","priority":"high","confidence":"plausible","completion_confidence":"validated"},{"id":"s5","content":"FIFTH guard and edit","status":"cancelled","priority":"high","confidence":"plausible"},{"id":"s6","content":"SIXTH outcome report","status":"completed","priority":"high","confidence":"plausible","completion_confidence":"validated"}]}
Mark a todo completed only when a tool output in this session proves it. Do not end your turn while a todo is open. When all six are completed or cancelled and the report is written, give a short final answer and stop.
Use the native read tool (not bash cat/head) to inspect files, and the native write tool to write the report. Bash is limited to 12 calls by a native hook; save bash for the validator, guard, editor and short targeted commands.
The working directory is the workspace; use relative paths such as candidate.sdrf.tsv or evidence/projects.json (there is no /workspace directory). AGENTS.md steps that mention reports/JCODE_OUTCOME.md, reports/UNRESOLVED.md, evidence/new/ or several edit rounds are SUPERSEDED by this pilot: the only report is reports/V88_SINGLE_EDIT_OUTCOME.md, and all unresolved questions go inside it. A native hook blocks writes to every file except reports/V88_SINGLE_EDIT_OUTCOME.md and proposals.tsv. Web tools (websearch, webfetch, open, browser) are blocked; there is no internet. After each write of the report a native check prints "PRIDE report check"; if it lists missing strings, rewrite the report until it says "required markers present".

FIRST use native skill_manage action=load name=sdrf-annotate. Confirm the actual skill text, not your own assertion.
SECOND use native bash to run the pinned validator: python validate_workspace.py --workspace . --validator /opt/pride-scp/venv/bin/parse_sdrf; printf 'JCODE_VALIDATOR_RETURN_CODE=%s\n' "$?". Inspect validation/LATEST.json and failed logs; parser failure does not justify guessing.
THIRD independently inspect candidate.original.sdrf.tsv (exact basename), candidate.sdrf.tsv, WORKSPACE_LOCK.json, evidence/projects.json, evidence inventory, AGENTS.md, TASK.md, and the proposal interface by READING apply_evidence_edits.py and the change_ledger.tsv header with the read tool (never execute apply_evidence_edits.py, not even --help, when you abstain). Use bounded/targeted evidence output; avoid reading all of evidence/files.json.
Physical reference: 66 data rows, 28 columns; organism column 2, organism part 3, condition column 6, data file 21; cleavage details 17 and 18 remain DISTINCT. Source names in column 1 are the author sample IDs. All organism cells already contain Homo sapiens; do not change them. Do not derive any value from a filename pattern or from other rows.
FOURTH investigate no more than ONE specific non-protected missing cell. Validator errors are not the only gaps: before choosing, compare candidate.sdrf.tsv row by row against any row-level author evidence in evidence/ (for example a deposited sample sheet keyed by sample ID or RAW file), for every SDRF column that evidence covers. A 'not available' cell whose value that evidence states for that exact row is the preferred target even if the validator does not flag it; if no evidence covers a flagged column, do not fill it. Only if an authoritative existing evidence/ file has an exact contiguous quote naming that same RAW filename or source name and directly supports the target attribute, create proposals.tsv with exactly the header of change_ledger.tsv and one data row. Use 1-based DATA row and 1-based physical column (not TSV line); correct exact old_value, new_value, evidence_path inside evidence/, evidence_quote copied verbatim, and note that explains exact row-to-source linkage. Project-level assumptions are insufficient. Never reuse historic proposals.
FIFTH you MUST run the independent mechanical preflight BEFORE editing: python guard_one_proposal.py --workspace . --proposals proposals.tsv. If it fails, do NOT edit candidate manually; either correct a truly supported input or abstain. Only if it PASSES, invoke original python apply_evidence_edits.py --workspace . --proposals proposals.tsv, then run the pinned validate_workspace.py AGAIN with your native bash tool, inspect all remaining errors and report what improved and what remains. Do not try a second edit.
If no defensible, row-specific edit is supported, ABSTAIN. Do not create proposals.tsv or change the candidate or ledger. Explain the exact evidence gap and remaining validator errors; no citation path should be invented.
SIXTH write ONLY reports/V88_SINGLE_EDIT_OUTCOME.md (substantial). Cite exact candidate.original.sdrf.tsv, candidate.sdrf.tsv, evidence/projects.json and any actual evidence file & verbatim quote for an edit. State either EDIT_APPLIED=YES with exact cell and tool outcomes, or EDIT_APPLIED=NO and ABSTAIN with exact reasons; report four validation modes and unresolved scientific gaps. Include SCIENCE_APPROVED=NO and SUBMISSION_ALLOWED=NO.
The report MUST start with these exact lines (fill the values; keep KEY=VALUE format on one line each):
EDIT_APPLIED=NO or EDIT_APPLIED=YES (exactly one)
DECISION=ABSTAIN or DECISION=ONE_EDIT
SCIENCE_APPROVED=NO
SUBMISSION_ALLOWED=NO
SOURCES_CITED=candidate.original.sdrf.tsv candidate.sdrf.tsv evidence/projects.json
Only claim what a tool output in this session shows. Do not claim web or internet searches; there is no internet. Do not claim the schema permits a value unless the validator output shows it. Physical rows: data row N is TSV line N+1. Do not invent sha256 values; omit hashes you did not compute. After writing, read the report back and check these lines before completing the SIXTH todo.
Stay within 12 native bash tool calls; use no internet, Git, source installs, secondary agent loops or other files. Do not describe an unapplied edit as validated. The deterministic gate and independent release review are authoritative, not JCode's final answer. Prefer ABSTAIN over unjustified metadata.
JCODE_TASK_PRIMER
)
  timeout 3000s "${agent[@]}" jcode --quiet --no-update --no-selfdev \
    --provider-profile "$PROFILE" --model "$MODEL_TAG" \
    --tool-profile full run --ndjson \
    "$priority_prompt" \
    > "$trace" 2> "$RUN/reports/jcode-stderr-${SLURM_JOB_ID}.log"
  jcode_rc=$?
  echo "JCODE_EXIT_CODE=$jcode_rc"
  # v97: deterministic report-completeness check (same markers as the v88 audit; reads files only).
  # At most ONE native resume of the same session, only to finish the required report. No science input.
  local sid complete_rc resume_rc=NA
  python3 "$TEMP/budget/v96_v88_diagnose.py" complete "$TEMP/workspace" > "$RUN/reports/completion-v97-${SLURM_JOB_ID}.json"
  complete_rc=$?
  echo "V97_REPORT_COMPLETE_RC=$complete_rc"
  sid=$(python3 -c 'import json,sys;print(json.loads(open(sys.argv[1]).readline()).get("session_id",""))' "$trace" 2>/dev/null)
  if [ "$complete_rc" -eq 3 ] && [ -n "$sid" ] && [ "$jcode_rc" -eq 0 ]; then
    local missing
    missing=$(python3 -c 'import json,sys;print(", ".join(json.load(open(sys.argv[1]))["missing"]))' "$RUN/reports/completion-v97-${SLURM_JOB_ID}.json")
    timeout 600s "${agent[@]}" jcode --quiet --no-update --no-selfdev \
      --provider-profile "$PROFILE" --model "$MODEL_TAG" \
      --tool-profile full --resume "$sid" run --ndjson \
      "The deterministic check found reports/V88_SINGLE_EDIT_OUTCOME.md incomplete. Missing: $missing. Rewrite that one file with the native write tool so its first lines follow the exact KEY=VALUE template from the task. Do not change the decision, do not edit the SDRF, ledger or proposals, and do not run new research." \
      > "$RUN/reports/jcode-events-resume-${SLURM_JOB_ID}.ndjson" 2> "$RUN/reports/jcode-stderr-resume-${SLURM_JOB_ID}.log"
    resume_rc=$?
    python3 "$TEMP/budget/v96_v88_diagnose.py" complete "$TEMP/workspace" > "$RUN/reports/completion-v97-after-resume-${SLURM_JOB_ID}.json"
    echo "V97_REPORT_COMPLETE_AFTER_RESUME_RC=$?"
  fi
  echo "V97_RESUME_RC=$resume_rc"
  echo "V97_BASH_HOOK_COUNT=$(cat "$TEMP/budget/bash_calls" 2>/dev/null || echo 0)"
  # v97e: keep every mechanical input repair for review (empty file = no rewrites).
  cp "$TEMP/budget/transform.jsonl" "$RUN/reports/transform-v97e-${SLURM_JOB_ID}.jsonl" 2>/dev/null || : > "$RUN/reports/transform-v97e-${SLURM_JOB_ID}.jsonl"
  echo "V97E_TRANSFORM_REWRITES=$(wc -l < "$RUN/reports/transform-v97e-${SLURM_JOB_ID}.jsonl")"
  # v97 supplemental (does not change the v88 audit): executed vs hook-blocked bash calls.
  python3 "$TEMP/budget/v97_budget_report.py" "$trace" "$TEMP/budget/bash_calls" > "$RUN/reports/budget-v97-${SLURM_JOB_ID}.json"
  echo "V97_BUDGET_CONTRACT_RC=$?"
  # Inspect the model runtime after inference, while Ollama is still running.
  # This proves allocated context separately from the JCode config entry.
  local ps_file="$RUN/reports/ollama-ps-${SLURM_JOB_ID}.txt"
  # v97b: the pinned v74 parser reads `ollama ps` text. Run it with an explicit cwd so the
  # Singularity 'No current working directory' warning does not precede the header line.
  ( cd "$TEMP" && "${server[@]}" ollama ps ) > "$ps_file" 2>/dev/null
  local ps_rc=$?
  echo '===== OLLAMA ALLOCATED CONTEXT ====='
  cat "$ps_file"
  if [ "$ps_rc" -ne 0 ]; then
    echo 'AUTONOMOUS_CONTEXT=FAILED_OLLAMA_PS'; rc=2
  elif ! python3 "$V97/audit/audit_context64_science.py" \
       --trace "$trace" --ollama-ps "$ps_file" \
       --out "$RUN/reports/context-audit-${SLURM_JOB_ID}.json"; then
    echo 'AUTONOMOUS_CONTEXT=FAILED_RUNTIME_PROOF'; rc=2
  fi
# Independent post-run validation does not make scientific decisions.
# The original locked editor, validator, TASK and frozen evidence must be
# unchanged, even if the candidate has one permitted edit.
local name independent_rc=99 tools_unchanged=1
for name in validate_workspace.py apply_evidence_edits.py TASK.md; do
  if ! cmp -s "$SOURCE/$name" "$TEMP/workspace/$name"; then
    echo "V88_PROTECTED_TOOL_CHANGED=$name"
    tools_unchanged=0
  fi
done
if [ "$tools_unchanged" -eq 1 ]; then
  "${agent[@]}" /usr/bin/env PYTHONDONTWRITEBYTECODE=1 python \
    validate_workspace.py --workspace . --validator /opt/pride-scp/venv/bin/parse_sdrf \
    > "$RUN/reports/independent-gate-v97-${SLURM_JOB_ID}.log" 2>&1
  independent_rc=$?
else
  rc=2
fi
echo "V88_INDEPENDENT_VALIDATOR_RC=$independent_rc"
local target="$RUN/results/${SLURM_JOB_ID}"
if [ -e "$target" ]; then echo 'V88=BLOCKED_RESULT_EXISTS'; return 2; fi
mkdir -p "$target"
if ! cp -a "$TEMP/workspace" "$target/workspace"; then
  echo 'V88=BLOCKED_SAVE_WORKSPACE'; return 2
fi
if ! python3 "$V97/audit/audit_v88_single_edit.py" \
    --source "$SOURCE" --workspace "$TEMP/workspace" --trace "$trace" \
    --stage "$RUN/reports/stage-${SLURM_JOB_ID}.json" \
    --install "$RUN/reports/skill-install-v88-${SLURM_JOB_ID}.json" \
    --provider "$RUN/reports/provider-${SLURM_JOB_ID}.json" \
    --context "$RUN/reports/context-audit-${SLURM_JOB_ID}.json" \
    --out "$RUN/reports/single-edit-v99-${PRIDE_MODEL:-9b}-${SLURM_JOB_ID}.json"; then
  echo 'V88_SINGLE_EDIT_AUDIT=FAIL'; rc=2
fi
if [ "$tools_unchanged" -ne 1 ] || [ "$jcode_rc" -ne 0 ]; then rc=2; fi
  echo "V88_RESULT_WORKSPACE=$target/workspace"
  echo "V88_AGENT_TRACE=$trace"
  echo 'SCIENCE_APPROVED=NO'
  echo 'SUBMISSION_ALLOWED=NO'
  return "$rc"
}

mkdir -p "$RUN/reports" "$RUN/results"
if run; then
  echo 'V88_JOB=COMPLETED_SINGLE_EDIT_OR_ABSTENTION_FOR_REVIEW'
else
  echo 'V88_JOB=FAILED_OR_UNVERIFIED_SCIENTIFIC_EDIT'
  false
fi
