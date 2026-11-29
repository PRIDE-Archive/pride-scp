# PXD046467 RAW transfer restage

Staged on 2026-11-29 for execution on Codon only. No RAW transfer was run on the local workstation.

## Inputs

- `PXD046467.raw.sources.txt`: 83 deterministic, unique PRIDE FTP RAW URLs extracted from the staged PXD046467 SDRF.
- Source-list SHA256: `764d348afbc9f4af06bf494d4288a264ff776bed2ae9cd0025e474a23aee1354`

## Codon execution

Run `submit_pxd046467_raw.sh` from the Codon host after copying this directory to the shared filesystem. The script performs a dry-run planning pass first, writes the manifest and planning evidence, then generates size-balanced Slurm shards. It does not execute any transfer directly. Restarting the transfer requires the operator to review `plan.json`, `plan.tsv`, and `evidence.tsv`, then invoke the printed `sbatch` command on Codon.

The destination is `/nfs/research/juan/DIA/singj/pride_transfer/PXD046467` and the transfer work/evidence directory is colocated under that destination at `.pride-scp-transfer/pxd046467-restage-20261129`.
