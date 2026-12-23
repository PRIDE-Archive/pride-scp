#!/usr/bin/env bash
set -euo pipefail
G=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$G/../.." && pwd)
C=$(git -C "$REPO" rev-parse --short HEAD)
BASE=/nfs/research/juan/singj/PRIDE_SCP_RANDOM100_20261215
R=$BASE/run_${C}
REMOTE=codon
mkdir -p "$G/remote_logs"
ssh -o BatchMode=yes "$REMOTE" "mkdir -p '$BASE' '$R/logs' '$R/out' '$R/bundle'"
rsync -a --delete "$G/bundle/" "$REMOTE:$R/bundle/"
rsync -a --delete "$G/design/" "$REMOTE:$R/design_discovery/"
rsync -a --delete "$REPO/tools/" "$REMOTE:$R/tools/"
rsync -a --delete "$REPO/crates/pride-scp-sdrf/templates/" "$REMOTE:$R/tools/templates/"
ssh -o BatchMode=yes "$REMOTE" "mkdir -p '$R/crates/pride-scp-sdrf/templates'"
rsync -a --delete "$REPO/crates/pride-scp-sdrf/templates/" "$REMOTE:$R/crates/pride-scp-sdrf/templates/"
rsync -a "$G/shards/acc_part"?? "$G/selection.json" "$G/accessions.txt" "$REPO/target/release/pride-scp" "$REPO/scripts/slurm/sdrf_agent.sbatch" "$REMOTE:$R/"
ssh -o BatchMode=yes "$REMOTE" "set -e; cd '$R'; sha256sum pride-scp > binary.sha256; sha256sum bundle/bundle.sha256 > bundle_sha_file.sha256; printf '%s\\n' '$C' > COMMIT; : > jobids.txt; for p in acc_part??; do mkdir -p 'out'/\$p; PRIDE_SCP_SIF=/nfs/research/juan/singj/pride-scp/containers/pride-scp_v0.5.14-hpc.sif PRIDE_SCP_BIN='$R/pride-scp' PRIDE_SCP_TOOLS_DIR='$R/tools' SOURCE_MATERIALIZATION=1 OLLAMA_MODEL_DIR=/nfs/research/juan/singj/pride-scp/models/ollama-qwen3.6-27b INPUT_BUNDLE='$R/bundle' DESIGN_DISCOVERY_DIR='$R/design_discovery' ACCESSIONS='$R'/\$p OUT='$R'/out/\$p TEMPLATES=auto VALIDATOR_TEMPLATE=ms-proteomics SINGULARITY_MODULE=singularityce/4.1.0 sbatch --parsable --export=ALL --job-name=r100-\$p --output='$R'/logs/%j-\$p.out '$R'/sdrf_agent.sbatch >> jobids.txt; done; echo RUN=$R; cat jobids.txt"
echo "REMOTE=$REMOTE"
echo "RUN=$R"
