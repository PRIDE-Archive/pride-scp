# Verified archive-backed SDRF recovery for PXD057685

Date: 2026-12-03

## Result

The two public BigBio SDRFs for PXD057685 are safe archive-backed partial sources after checking the deposited ZIP central directories. No archive payload was downloaded.

| curated source | rows | verified archive | verified members |
|---|---:|---|---:|
| `PXD057685-200pghela.sdrf.tsv` | 8 | `200pgHeLa_raw.zip` | 8/8 |
| `PXD057685-500pghela.sdrf.tsv` | 9 | `500pgHeLa_raw.zip` | 9/9 |

The archive listing was obtained with `tools/list_archive_members.py`, using HTTP range requests and `listing_complete=true`. Every curated `comment[data file]` value matched exactly one listed `.d` acquisition, with no missing or ambiguous members.

## Staging contract

The agent already supports this evidence contract. Stage the following files under the accession annotation and resolved-SDRF directories in the Codon package:

1. Merge the two curated files into one accession-scoped candidate named `PXD057685.sdrf.tsv`. Preserve the common header and append the 8-row and 9-row bodies.
2. Copy the verified archive listing to `annotations/PXD057685/PXD057685.archive_members.tsv`.
3. Keep `listing_complete=true`, the exact archive names, and the exact member names. Do not add the unresolved `xenopus.zip` archive.
4. Run the agent with `--resolved-sdrf-dir` pointing at the directory containing `PXD057685.sdrf.tsv`.

The existing loader expands only listed deposited archives into their members. The strict-subset gate then accepts the merged candidate only for those 17 verified members, while leaving `xenopus.zip` unresolved and fail-closed.

## Verified PXD054440 recovery

The two public curated SDRFs for PXD054440 are also safe archive-backed partial sources:

| curated source | rows | verified members |
|---|---:|---:|
| `PXD054440-single-cell.sdrf.tsv` | 264 | 264/264 |
| `PXD054440-dia-acquisition.sdrf.tsv` | 394 | 394/394 |

All 658 data-file values matched exactly one member from the four deposited ZIP archives. Each archive central directory was read successfully with `listing_complete=true`; no payload was downloaded. The two source headers differ, so the staging step must merge their union of columns, padding absent fields with `not available`, into `PXD054440.sdrf.tsv`.

Use the same annotation layout as PXD057685, with `annotations/PXD054440/PXD054440.archive_members.tsv`. Do not infer mappings for any files outside those 658 verified members.

## Evidence files

The local source files are retained in the ignored staging area:

- `work/external_sdrf_sources/PXD057685-200pghela.sdrf.tsv`
- `work/external_sdrf_sources/PXD057685-500pghela.sdrf.tsv`
- generated listing: `PXD057685.archive_members.tsv`

This does not authorize biological inference for Xenopus or any unlisted archive.
