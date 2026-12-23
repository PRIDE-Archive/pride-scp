#!/bin/bash -l
# Run `pride-scp sdrf-agent` on one GPU node with a job-local Ollama server.
#
# Required environment:
#   PRIDE_SCP_SIF     PRIDE-SCP Apptainer/Singularity image (contains ollama and parse_sdrf)
#   PRIDE_SCP_BIN     pride-scp binary (a host path, or "pride-scp" to use the one in the image)
#   OLLAMA_MODEL_DIR  Ollama model store that holds the base model
#   INPUT_BUNDLE      bundle from scripts/prepare_hpc_semantic_inputs.py
#                     (snapshot/, publication_manifest.tsv, annotations/)
#   ACCESSIONS        accession list, one PXD per line
#   OUT               output directory
# Optional environment:
#   PARSE_SDRF        validator executable inside the container (default: parse_sdrf in the image)
#   EXTRA_BINDS       space-separated host directories to bind (for example for PARSE_SDRF)
#   RESOLVED_SDRF_DIR, DESIGN_DISCOVERY_DIR, PRIDEQC_WORK_DIR,
#   BASE_MODEL (default qwen3.6:27b), MODEL (default qwen3.6:27b-t0),
#   VALIDATOR_TEMPLATE (parse_sdrf template, default ms-proteomics; auto mode uses
#   each accession's declared templates),
#   TEMPLATES (sdrf-agent --templates: auto (default), single-cell, or a list),
#   SINGULARITY_MODULE (module to load, for example singularityce/4.1.0),
#   PRIDE_SCP_TOOLS_DIR (optional staged Python source-materialization tools),
#   SOURCE_MATERIALIZATION=1 (run depositor/search/header materializers before
#   the agent; requires PRIDE_SCP_TOOLS_DIR),
#   DESIGN_LEGEND=1 (run the design legend step), ONTOLOGY_LABELS (label TSV from
#   tools/export_ontology_labels.py, for the legend's ontology gate)
#
# Exit codes: 0 at least one accession gave a draft, 2 setup failure,
#             3 no accession gave a draft, other: sdrf-agent exit code.
#
# Usage: mkdir -p logs && sbatch --output=logs/%j.out scripts/slurm/sdrf_agent.sbatch
#SBATCH --job-name=pride-scp-sdrf-agent
#SBATCH --gres=gpu:1
#SBATCH --cpus-per-task=8
#SBATCH --mem=64G
#SBATCH --time=12:00:00
set -euo pipefail
: "${PRIDE_SCP_SIF:?}" "${PRIDE_SCP_BIN:?}" "${OLLAMA_MODEL_DIR:?}" "${INPUT_BUNDLE:?}"
: "${ACCESSIONS:?}" "${OUT:?}"
PARSE_SDRF=${PARSE_SDRF:-parse_sdrf}
BASE_MODEL=${BASE_MODEL:-qwen3.6:27b}
MODEL=${MODEL:-qwen3.6:27b-t0}
VALIDATOR_TEMPLATE=${VALIDATOR_TEMPLATE:-ms-proteomics}
TEMPLATES=${TEMPLATES:-auto}
# Bundles produced by prepare_hpc_semantic_inputs.py may contain the optional
# accession-scoped manuscript cache. Use it unless the caller supplied a
# different design-discovery directory explicitly.
if [ -z "${DESIGN_DISCOVERY_DIR:-}" ] && [ -d "$INPUT_BUNDLE/design_discovery" ]; then
  DESIGN_DISCOVERY_DIR="$INPUT_BUNDLE/design_discovery"
fi
if [ -n "${SINGULARITY_MODULE:-}" ]; then module load "$SINGULARITY_MODULE"; fi
if command -v apptainer >/dev/null 2>&1; then
  CONTAINER_BIN=apptainer
elif command -v singularity >/dev/null 2>&1; then
  CONTAINER_BIN=singularity
else
  echo "ERROR: neither apptainer nor singularity is available" >&2
  exit 2
fi
command -v ss >/dev/null 2>&1 || { echo "ERROR: ss (iproute2) is required to verify the Ollama port owner" >&2; exit 2; }

LOGS=$OUT/logs
mkdir -p "$OUT" "$LOGS"
ANNOTATIONS=$INPUT_BUNDLE/annotations
if [ "${SOURCE_MATERIALIZATION:-}" = 1 ] && [ -n "${PRIDE_SCP_TOOLS_DIR:-}" ]; then
  ANNOTATIONS=$OUT/annotations
  mkdir -p "$ANNOTATIONS"
  if [ -d "$INPUT_BUNDLE/annotations" ]; then
    cp -a "$INPUT_BUNDLE/annotations/." "$ANNOTATIONS/"
  fi
  python3 "$PRIDE_SCP_TOOLS_DIR/fetch_depositor_sources.py" \
    --snapshot "$INPUT_BUNDLE/snapshot" \
    --accessions-file "$ACCESSIONS" \
    --annotations-dir "$ANNOTATIONS" \
    --reuse > "$LOGS/depositor_sources.log" 2>&1
  python3 "$PRIDE_SCP_TOOLS_DIR/fetch_search_parameters.py" \
    --snapshot "$INPUT_BUNDLE/snapshot" \
    --accessions-file "$ACCESSIONS" \
    --annotations-dir "$ANNOTATIONS" \
    --reuse > "$LOGS/search_parameters.log" 2>&1
  python3 "$PRIDE_SCP_TOOLS_DIR/raw_header_instruments.py" \
    --snapshot "$INPUT_BUNDLE/snapshot" \
    --accessions-file "$ACCESSIONS" \
    --annotations-dir "$ANNOTATIONS" \
    --workers "${SOURCE_MATERIALIZATION_WORKERS:-8}" > "$LOGS/raw_header_instruments.log" 2>&1
fi
TEMP=$(mktemp -d "${SLURM_TMPDIR:-${TMPDIR:-/tmp}}/pride-scp-sdrf-XXXXXX")
SERVER_PID=
cleanup() {
  if [ -n "$SERVER_PID" ]; then kill "$SERVER_PID" 2>/dev/null || true; wait "$SERVER_PID" 2>/dev/null || true; fi
  chmod -R u+rwX "$TEMP" 2>/dev/null || true
  rm -rf -- "$TEMP"
}
trap cleanup EXIT

# Node-local copy of the model store; the shared store stays read-only.
mkdir -p "$TEMP/home" "$TEMP/models"
cp -a "$OLLAMA_MODEL_DIR/." "$TEMP/models/"

PORT=$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1]);s.close()')
HOST=127.0.0.1:$PORT
ENV="OLLAMA_HOST=$HOST,OLLAMA_MODELS=$TEMP/models,OLLAMA_NO_CLOUD=1,OLLAMA_KEEP_ALIVE=10m,OLLAMA_CONTEXT_LENGTH=65536,OLLAMA_NUM_PARALLEL=1"
SING=("$CONTAINER_BIN" exec --nv --cleanenv --bind "$TEMP:$TEMP" --env "$ENV" "$PRIDE_SCP_SIF" /usr/bin/env "HOME=$TEMP/home")
BINDS=()
declare -A BOUND=()
BIN_DIR=
if [ -f "$PRIDE_SCP_BIN" ]; then BIN_DIR=$(dirname "$PRIDE_SCP_BIN"); fi
if [ -n "${PRIDE_SCP_TOOLS_DIR:-}" ]; then PRIDE_SCP_TOOLS_DIR=$(cd "$PRIDE_SCP_TOOLS_DIR" && pwd -P); fi
for d in "$INPUT_BUNDLE" "$OUT" "$ANNOTATIONS" "$(dirname "$ACCESSIONS")" "$TEMP" \
         ${RESOLVED_SDRF_DIR:+"$RESOLVED_SDRF_DIR"} ${DESIGN_DISCOVERY_DIR:+"$DESIGN_DISCOVERY_DIR"} \
         ${PRIDEQC_WORK_DIR:+"$PRIDEQC_WORK_DIR"} ${ONTOLOGY_LABELS:+"$(dirname "$ONTOLOGY_LABELS")"} \
         ${PRIDE_SCP_TOOLS_DIR:+"$PRIDE_SCP_TOOLS_DIR"} ${BIN_DIR:+"$BIN_DIR"} ${EXTRA_BINDS:-}; do
  [ -n "${BOUND[$d]:-}" ] && continue
  BOUND[$d]=1
  BINDS+=(--bind "$d:$d")
done
AGENT_ENV=()
[ "${DESIGN_LEGEND:-}" = 1 ] && AGENT_ENV+=("PRIDE_SCP_DESIGN_LEGEND=1")
[ -n "${ONTOLOGY_LABELS:-}" ] && AGENT_ENV+=("PRIDE_SCP_ONTOLOGY_LABELS=$ONTOLOGY_LABELS")
[ -n "${PRIDE_SCP_TOOLS_DIR:-}" ] && AGENT_ENV+=("PRIDE_SCP_TOOLS_DIR=$PRIDE_SCP_TOOLS_DIR")
CLI=("$CONTAINER_BIN" exec --cleanenv "${BINDS[@]}" "$PRIDE_SCP_SIF" /usr/bin/env "HOME=$TEMP/home" "${AGENT_ENV[@]}")

# The validator must run inside the container, so check it there.
"${CLI[@]}" sh -c 'command -v "$1" >/dev/null && "$1" --help >/dev/null' _ "$PARSE_SDRF" \
  || { echo "ERROR: validator '$PARSE_SDRF' is not executable inside $PRIDE_SCP_SIF" >&2; exit 2; }

# The loopback port is visible to other jobs on the node, including other jobs
# of the same user. Accept the server only when the listening socket belongs to
# a process descended from this job's `ollama serve` launch (SERVER_PID). `ss -p`
# shows the owner only for processes of the current user, so a listener with no
# visible owner is never accepted.
descends_from_server() {
  local pid=$1
  while [ -n "$pid" ] && [ "$pid" -gt 1 ]; do
    [ "$pid" = "$SERVER_PID" ] && return 0
    pid=$(awk '/^PPid:/ {print $2}' "/proc/$pid/status" 2>/dev/null)
  done
  return 1
}
port_owned_by_ollama() {
  local listeners pid
  listeners=$(ss -ltnpH "sport = :$PORT" 2>/dev/null)
  if [[ $listeners == *'users:(("ollama"'* ]]; then
    pid=$(sed -n 's/.*users:(("ollama",pid=\([0-9]*\).*/\1/p' <<< "$listeners" | head -1)
    descends_from_server "$pid" && return 0
    echo "ERROR: port $PORT is held by an ollama server of another job: $listeners" >&2
    exit 2
  fi
  if [[ $listeners == *'users:'* ]]; then
    echo "ERROR: port $PORT is held by another process: $listeners" >&2
    exit 2
  fi
  return 1
}

"${SING[@]}" ollama serve > "$LOGS/ollama.log" 2>&1 &
SERVER_PID=$!
READY=0
for _ in $(seq 1 90); do
  if port_owned_by_ollama && curl --silent --fail --max-time 5 "http://$HOST/api/version" >/dev/null; then READY=1; break; fi
  kill -0 "$SERVER_PID" 2>/dev/null || { tail -80 "$LOGS/ollama.log"; exit 2; }
  sleep 2
done
[ "$READY" = 1 ] || { echo "ERROR: no Ollama server owned by this job is listening on port $PORT" >&2; tail -80 "$LOGS/ollama.log"; exit 2; }

# Deterministic decoding: temperature 0 variant of the base model.
printf 'FROM %s\nPARAMETER temperature 0\n' "$BASE_MODEL" > "$TEMP/Modelfile"
timeout 300 "${SING[@]}" ollama create "$MODEL" -f "$TEMP/Modelfile" > "$LOGS/ollama-create.log" 2>&1

OPTIONAL=()
[ -n "${RESOLVED_SDRF_DIR:-}" ] && OPTIONAL+=(--resolved-sdrf-dir "$RESOLVED_SDRF_DIR")
[ -n "${DESIGN_DISCOVERY_DIR:-}" ] && OPTIONAL+=(--design-discovery-dir "$DESIGN_DISCOVERY_DIR")
[ -n "${PRIDEQC_WORK_DIR:-}" ] && OPTIONAL+=(--prideqc --prideqc-install-if-missing --prideqc-work-dir "$PRIDEQC_WORK_DIR" --prideqc-max-files 16)

SUMMARY=$OUT/scientific_agent_summary.json
# Keep a summary from an earlier run apart so only this run's summary is checked.
if [ -f "$SUMMARY" ]; then mv -f "$SUMMARY" "$SUMMARY.prev"; fi
set +e
"${CLI[@]}" "$PRIDE_SCP_BIN" sdrf-agent \
  --accessions-file "$ACCESSIONS" \
  --snapshot "$INPUT_BUNDLE/snapshot" \
  --publication-manifest "$INPUT_BUNDLE/publication_manifest.tsv" \
  --annotations-dir "$ANNOTATIONS" \
  "${OPTIONAL[@]}" \
  --output "$OUT" \
  --model "$MODEL" --ollama-url "http://$HOST/api/generate" --timeout 1200 \
  --max-evidence-items 128 --max-evidence-chars 60000 --max-files-in-prompt 64 \
  --max-agent-turns 12 --max-tool-actions 20 --max-validator-cycles 3 \
  --external-validator "$PARSE_SDRF" --external-validator-template "$VALIDATOR_TEMPLATE" --templates "$TEMPLATES" \
  --no-progress > "$LOGS/agent.stdout" 2> "$LOGS/agent.stderr"
RC=$?
set -e
echo "AGENT_EXIT=$RC" >> "$LOGS/agent.stderr"
[ "$RC" = 0 ] || exit "$RC"

# sdrf-agent exits 0 even when every accession failed. Check this run's summary.
if [ ! -f "$SUMMARY" ]; then
  echo "ERROR: sdrf-agent did not write $SUMMARY" >&2
  exit 3
fi
read -r SUCCESSFUL REQUESTED < <(python3 -c 'import json,sys;s=json.load(open(sys.argv[1]));print(s["successful"],s["accessions_requested"])' "$SUMMARY")
echo "accessions requested=$REQUESTED successful=$SUCCESSFUL (details: $OUT/scientific_agent_results.tsv)"
if [ "$SUCCESSFUL" = 0 ]; then
  echo "ERROR: no accession gave a draft; see $OUT/scientific_agent_results.tsv" >&2
  exit 3
fi
