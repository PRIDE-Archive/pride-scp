#!/bin/bash -l
# Run `pride-scp sdrf-agent` on one GPU node with a private Ollama server.
#
# Required environment:
#   PRIDE_SCP_SIF     PRIDE-SCP Singularity/Apptainer image (contains ollama)
#   PRIDE_SCP_BIN     pride-scp binary (or set to "pride-scp" to use the one in the image)
#   OLLAMA_MODEL_DIR  Ollama model store that holds the base model
#   INPUT_BUNDLE      bundle from scripts/prepare_hpc_semantic_inputs.py
#                     (snapshot/, publication_manifest.tsv, annotations/)
#   ACCESSIONS        accession list, one PXD per line
#   OUT               output directory
#   PARSE_SDRF        parse_sdrf executable used as the external validator
# Optional environment:
#   RESOLVED_SDRF_DIR, DESIGN_DISCOVERY_DIR, PRIDEQC_WORK_DIR,
#   BASE_MODEL (default qwen3.6:27b), MODEL (default qwen3.6:27b-t0),
#   SINGULARITY_MODULE (module to load, for example singularityce/4.1.0)
#
# Usage: sbatch --output=logs/%j.out scripts/slurm/sdrf_agent.sbatch
#SBATCH --job-name=pride-scp-sdrf-agent
#SBATCH --gres=gpu:1
#SBATCH --cpus-per-task=8
#SBATCH --mem=64G
#SBATCH --time=12:00:00
set -euo pipefail
: "${PRIDE_SCP_SIF:?}" "${PRIDE_SCP_BIN:?}" "${OLLAMA_MODEL_DIR:?}" "${INPUT_BUNDLE:?}"
: "${ACCESSIONS:?}" "${OUT:?}" "${PARSE_SDRF:?}"
BASE_MODEL=${BASE_MODEL:-qwen3.6:27b}
MODEL=${MODEL:-qwen3.6:27b-t0}
if [ -n "${SINGULARITY_MODULE:-}" ]; then module load "$SINGULARITY_MODULE"; fi

LOGS=$OUT/logs
mkdir -p "$OUT" "$LOGS"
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
SING=(singularity exec --nv --cleanenv --bind "$TEMP:$TEMP" --env "$ENV" "$PRIDE_SCP_SIF" /usr/bin/env "HOME=$TEMP/home")
BINDS=()
for d in "$INPUT_BUNDLE" "$OUT" "$(dirname "$ACCESSIONS")" "$(dirname "$PARSE_SDRF")" "$TEMP" \
         ${RESOLVED_SDRF_DIR:+"$RESOLVED_SDRF_DIR"} ${DESIGN_DISCOVERY_DIR:+"$DESIGN_DISCOVERY_DIR"} \
         ${PRIDEQC_WORK_DIR:+"$PRIDEQC_WORK_DIR"}; do
  BINDS+=(--bind "$d:$d")
done
if [ -f "$PRIDE_SCP_BIN" ]; then BINDS+=(--bind "$(dirname "$PRIDE_SCP_BIN"):$(dirname "$PRIDE_SCP_BIN")"); fi
CLI=(singularity exec --cleanenv "${BINDS[@]}" "$PRIDE_SCP_SIF" /usr/bin/env "HOME=$TEMP/home")

"${SING[@]}" ollama serve > "$LOGS/ollama.log" 2>&1 &
SERVER_PID=$!
for _ in $(seq 1 90); do
  curl --silent --fail "http://$HOST/api/version" >/dev/null && break
  kill -0 "$SERVER_PID" 2>/dev/null || { tail -80 "$LOGS/ollama.log"; exit 2; }
  sleep 2
done
curl --silent --fail "http://$HOST/api/version" >/dev/null

# Deterministic decoding: temperature 0 variant of the base model.
printf 'FROM %s\nPARAMETER temperature 0\n' "$BASE_MODEL" > "$TEMP/Modelfile"
timeout 300 "${SING[@]}" ollama create "$MODEL" -f "$TEMP/Modelfile" > "$LOGS/ollama-create.log" 2>&1

OPTIONAL=()
[ -n "${RESOLVED_SDRF_DIR:-}" ] && OPTIONAL+=(--resolved-sdrf-dir "$RESOLVED_SDRF_DIR")
[ -n "${DESIGN_DISCOVERY_DIR:-}" ] && OPTIONAL+=(--design-discovery-dir "$DESIGN_DISCOVERY_DIR")
[ -n "${PRIDEQC_WORK_DIR:-}" ] && OPTIONAL+=(--prideqc --prideqc-install-if-missing --prideqc-work-dir "$PRIDEQC_WORK_DIR" --prideqc-max-files 16)

set +e
"${CLI[@]}" "$PRIDE_SCP_BIN" sdrf-agent \
  --accessions-file "$ACCESSIONS" \
  --snapshot "$INPUT_BUNDLE/snapshot" \
  --publication-manifest "$INPUT_BUNDLE/publication_manifest.tsv" \
  --annotations-dir "$INPUT_BUNDLE/annotations" \
  "${OPTIONAL[@]}" \
  --output "$OUT" \
  --model "$MODEL" --ollama-url "http://$HOST/api/generate" --timeout 1200 \
  --max-evidence-items 128 --max-evidence-chars 60000 --max-files-in-prompt 64 \
  --max-agent-turns 12 --max-tool-actions 20 --max-validator-cycles 3 \
  --external-validator "$PARSE_SDRF" --external-validator-template single-cell \
  --no-progress > "$LOGS/agent.stdout" 2> "$LOGS/agent.stderr"
RC=$?
set -e
echo "AGENT_EXIT=$RC" >> "$LOGS/agent.stderr"
exit "$RC"
