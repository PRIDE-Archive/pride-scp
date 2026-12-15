#!/bin/bash -l
# Run `pride-scp sdrf-design-legend` on one GPU node with a job-local Ollama server
# (the design legend step on its own, for measurement against curated SDRFs).
#
# Required environment:
#   PRIDE_SCP_SIF, PRIDE_SCP_BIN, OLLAMA_MODEL_DIR  as for sdrf_agent.sbatch
#   SNAPSHOT          PRIDE snapshot directory (projects/, files/)
#   ANNOTATIONS       annotations directory with <PXD>/<PXD>.run_labels.tsv
#   ACCESSIONS        accession list, one PXD per line
#   OUT               output directory
# Optional environment:
#   PUBLICATION_MANIFEST, BASE_MODEL (default qwen3.6:27b), MODEL (default qwen3.6:27b-t0),
#   ONTOLOGY_LABELS (tools/export_ontology_labels.py output; without it the cell type,
#   organism part and disease legend values are rejected), SINGULARITY_MODULE
#
# Usage: mkdir -p logs && sbatch --output=logs/%j.out scripts/slurm/sdrf_design_legend.sbatch
#SBATCH --job-name=pride-scp-design-legend
#SBATCH --gres=gpu:1
#SBATCH --cpus-per-task=8
#SBATCH --mem=64G
#SBATCH --time=12:00:00
set -euo pipefail
: "${PRIDE_SCP_SIF:?}" "${PRIDE_SCP_BIN:?}" "${OLLAMA_MODEL_DIR:?}" "${SNAPSHOT:?}" "${ANNOTATIONS:?}"
: "${ACCESSIONS:?}" "${OUT:?}"
BASE_MODEL=${BASE_MODEL:-qwen3.6:27b}
MODEL=${MODEL:-qwen3.6:27b-t0}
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
for d in "$SNAPSHOT" "$ANNOTATIONS" "$OUT" "$(dirname "$ACCESSIONS")" "$TEMP" \
         ${PUBLICATION_MANIFEST:+"$(dirname "$PUBLICATION_MANIFEST")"} ${ONTOLOGY_LABELS:+"$(dirname "$ONTOLOGY_LABELS")"} \
         ${BIN_DIR:+"$BIN_DIR"} ${EXTRA_BINDS:-}; do
  [ -n "${BOUND[$d]:-}" ] && continue
  BOUND[$d]=1
  BINDS+=(--bind "$d:$d")
done
CLI=("$CONTAINER_BIN" exec --cleanenv "${BINDS[@]}" "$PRIDE_SCP_SIF" /usr/bin/env "HOME=$TEMP/home")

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
[ -n "${PUBLICATION_MANIFEST:-}" ] && OPTIONAL+=(--publication-manifest "$PUBLICATION_MANIFEST")
[ -n "${ONTOLOGY_LABELS:-}" ] && OPTIONAL+=(--ontology-labels "$ONTOLOGY_LABELS")
"${CLI[@]}" "$PRIDE_SCP_BIN" sdrf-design-legend \
  --accessions-file "$ACCESSIONS" --snapshot "$SNAPSHOT" --annotations-dir "$ANNOTATIONS" \
  "${OPTIONAL[@]}" --output "$OUT" \
  --model "$MODEL" --ollama-url "http://$HOST/api/generate" --timeout 1200 \
  > "$LOGS/legend.stdout" 2> "$LOGS/legend.stderr"
