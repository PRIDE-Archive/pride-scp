# SDRF curator mapping request

Date: 2026-12-03

The SDRF agent and external validator are passing the projects for which source-closed row evidence is available. The remaining blocked projects need explicit file-level mappings rather than project-wide guesses.

## Required mapping schema

For every RAW or archive member, provide:

- PRIDE accession
- deposited file or archive member name
- sample or source identifier
- organism
- organism part or cell type
- single-cell isolation protocol, when applicable
- biological replicate
- technical replicate
- fraction identifier
- cell identifier or branch identifier
- label, carrier, and reference channel, when applicable
- evidence source and page, table, supplement, or repository record

## Highest-priority requests

### PXD004892
Provide the file-keyed mapping for the mixed top-down workflow, separating oocyte-cumulus complexes, oocytes, granulosa-cell or cumulus fractions, pooled extracts, and any single-cell or ICM-MS material. Include the physical isolation method for each eligible branch. The project cannot receive one project-wide isolation value.

### PXD045500
Provide the organism and isolation protocol for each RAW-file cohort. Confirm which rows are single-cell, which are bulk controls, and whether the `cellenONE` value applies only to the 40-cell branch or to additional files.

### PXD057685
Provide archive-member mappings for `200pgHeLa_raw.zip`, `500pgHeLa_raw.zip`, and `xenopus.zip`. Identify which members are HeLa digest controls and which are Xenopus single-cell blastomeres, with biological and technical replicates and the isolation method for the Xenopus branch.

### PXD063566
Provide mappings from members of `diaPASEF_method_development_200pgHeLa.7z`, `singlecell_analysis.7z`, `subcellular_UV_analysis.7z`, and `subcellular_analysis.7z` to sample branch, organism, D1/D11/D12 pole or blastomere identity, biological and technical replicate, fraction, and isolation or microprobe sampling method.

## Other blocked accessions

For PXD006182, PXD010489, PXD029320, PXD034370, PXD042367, PXD046863, PXD054440, PXD058457, PXD064501, PXD064518, PXD069039, PXD071819, and PXD081782, provide the same file-level mapping schema. The dominant unresolved fields are organism, biological replicate, technical replicate, fraction identifier, cell identifier, and isolation method.

## Acceptance rule

The agent will consume these records only when the mapping is exact, source-backed, and tied to the deposited file or archive member. Missing evidence must remain `not available` or unresolved rather than being inferred from a project-wide value or filename alone.
