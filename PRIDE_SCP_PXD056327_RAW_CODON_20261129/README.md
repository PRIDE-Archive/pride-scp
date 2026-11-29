# PXD056327 RAW transfer staging for Codon

This package deliberately contains a Codon/Slurm job definition only. It does not
run the RAW transfer on the local workstation.

## Source and destination

- PRIDE accession: `PXD056327`
- PRIDE archive root: `https://ftp.pride.ebi.ac.uk/pride/data/archive/2026/02/PXD056327/`
- Destination: `/nfs/research/juan/DIA/singj/pride_transfer/PXD056327`
- Selection: `*.raw` only

## Workflow

1. Run `run_pxd056327_raw.sbatch` on Codon as `pst_prd` with `TRANSFER_MODE=plan`.
   This performs metadata discovery and writes the manifest, summary, and checksums,
   but does not download RAW files or submit transfer shards.
2. Inspect the generated evidence under the destination's `.pride-scp-transfer/`.
3. Restart with `TRANSFER_MODE=execute` only after the plan is accepted. The same job
   generates size-balanced Slurm shards and submits them with `sbatch`.
4. Preserve the generated manifest, Slurm job IDs, logs, and final byte-size checks as
   the transfer evidence packet.

The launcher is intentionally fail-closed when the binary or destination is not
available. Set `PRIDE_SCP_BIN` if the installed binary is not at the default path.
