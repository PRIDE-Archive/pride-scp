#!/usr/bin/env bash
# Local equivalent of the CI checks.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

python3 -m json.tool config/discovery_terms.json >/dev/null
python3 -m py_compile python/stages/*.py scripts/*.py tools/*.py
python3 -m unittest discover -s tests
python3 scripts/prepare_hpc_semantic_inputs.py --self-test >/dev/null
for f in scripts/*.sh scripts/slurm/*.sbatch containers/*.sh; do bash -n "$f"; done
echo "Python and shell checks: OK"

cargo fmt --all -- --check
cargo check --workspace
cargo test --workspace
echo "Rust workspace: OK"
