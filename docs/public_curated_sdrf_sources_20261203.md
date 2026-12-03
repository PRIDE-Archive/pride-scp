# Public curated SDRF sources

Date: 2026-12-03

ProteomeCentral identifies community-curated SDRFs from the `bigbio/sdrf-annotated-datasets` repository. The following files were retrieved through the GitHub Contents API and staged under `work/external_sdrf_sources/` for evidence review:

| Accession | Curated file | SHA-256 |
|---|---|---|
| PXD006182 | PXD006182-ms-proteomics.sdrf.tsv | c99a7f0f167bbd3bfbcac137c0832c5e35786484a0352d0b3bcd2b2a1819da41 |
| PXD006182 | PXD006182-single-cell.sdrf.tsv | 34c67f68dc7507ffdec6f97d2ce62fb68e0472e4d18d43be3479cc68f636cb26 |
| PXD054440 | PXD054440-dia-acquisition.sdrf.tsv | adec5d5aa4df918a5b0d82e8c4df823dc481c4a5dbbc8fd95bdfae830d35dd0e |
| PXD054440 | PXD054440-single-cell.sdrf.tsv | e361d3087e803429748796c8d035237a442eb13e97d7cabd47fdec5ed89075bf |
| PXD057685 | PXD057685-200pghela.sdrf.tsv | e9811f85b34cdded3a006c83ac015b7ab7b59d3b4f03d76d5cb7bdfdfea4fff5 |
| PXD057685 | PXD057685-500pghela.sdrf.tsv | b40bbc060940e3590f44a9b900c8b7045b9a131c92cff58c5f926888aede5611 |

## Review notes

- PXD057685 has separate curated SDRFs for the 200 pg and 500 pg HeLa control/reference branches. They contain exact inner `.d` data-file names and should not be conflated with the unresolved `xenopus.zip` branch.
- PXD006182 and PXD054440 each have split curated SDRFs for distinct acquisition or single-cell branches.
- These sources are evidence inputs, not automatically trusted full-accession replacements. They must pass repository coverage and exact data-file linkage checks before the agent can preserve or overlay them.
- The local historical validator runtime was not present during this staging pass. Validation must run with the current validator runtime before a Codon rerun.

Canonical repository: https://github.com/bigbio/sdrf-annotated-datasets
