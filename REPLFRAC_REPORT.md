# Replicate and fraction recovery report

Local verification used the rebuilt release binary and the warm `baseline_cache`.
All requested technical-replicate and fraction-identifier targets produced zero
`not available` cells. Missing biological-replicate targets from `fail_fields.tsv`
were PXD020805 and PXD056432; both produced zero missing cells.

| Accession | Rule | Provenance example | Result |
|---|---|---|---|
| PXD020483 | derived from row/run structure | assay name from source rows -> technical replicate sequence | 0 missing technical replicates |
| PXD030524 | derived from row/run structure | assay name from source rows -> technical replicate sequence | 0 missing technical replicates |
| PXD036024 | spec/default 1 where no distinct run suffix was available | assay name from source rows -> 1 | 0 missing technical replicates |
| PXD036909 | derived from row/run structure | assay name from source rows -> technical replicate sequence | 0 missing technical replicates |
| PXD038889 | spec/default 1 where no distinct run suffix was available | assay name from source rows -> 1 | 0 missing technical replicates |
| PXD043546 | spec/default 1 where no distinct run suffix was available | assay name from source rows -> 1 | 0 missing technical replicates |
| PXD051155 | derived from row/run structure | assay name from source rows -> technical replicate sequence | 0 missing technical replicates |
| PXD009708 | spec/default 1, no usable fraction token in row text | assay/data-file text -> 1 | 0 missing fraction identifiers |
| PXD020362 | spec/default 1, no usable fraction token in row text | assay/data-file text -> 1 | 0 missing fraction identifiers |
| PXD020537 | spec/default 1, no usable fraction token in row text | assay/data-file text -> 1 | 0 missing fraction identifiers |
| PXD041234 | spec/default 1, no usable fraction token in row text | assay/data-file text -> 1 | 0 missing fraction identifiers |
| PXD045319 | spec/default 1, no usable fraction token in row text | assay/data-file text -> 1 | 0 missing fraction identifiers |
| PXD045840 | spec/default 1, no usable fraction token in row text | assay/data-file text -> 1 | 0 missing fraction identifiers |
| PXD050529 | spec/default 1, no usable fraction token in row text | assay/data-file text -> 1 | 0 missing fraction identifiers |
| PXD062328 | spec/default 1, no usable fraction token in row text | assay/data-file text -> 1 | 0 missing fraction identifiers |
| PXD066833 | spec/default 1, no usable fraction token in row text | assay/data-file text -> 1 | 0 missing fraction identifiers |
| PXD072594 | spec/default 1, no usable fraction token in row text | assay/data-file text -> 1 | 0 missing fraction identifiers |
| PXD020805 | SDRF biological-replicate default 1 | missing biological replicate cell -> 1 | 0 missing biological replicates |
| PXD056432 | SDRF biological-replicate default 1 | missing biological replicate cell -> 1 | 0 missing biological replicates |

No accession was left fail-closed among the requested targets. Spot checks
PXD003884, PXD043839, and PXD020805 confirmed concrete values in the three
target columns were unchanged.
