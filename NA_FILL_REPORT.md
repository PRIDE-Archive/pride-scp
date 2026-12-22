# Replicate/fraction NA filler follow-up

The late technical-replicate, biological-replicate, and fraction-identifier fillers now treat these cell values as missing, using trim plus case-insensitive comparison:

- empty or whitespace-only
- `not available`
- `not applicable`
- `n/a`
- `na`

The shared missing-cell helper used by unrelated columns was not changed. Concrete replicate and fraction values remain authoritative. The biological replicate filler applies the SDRF default `1` when the value is semantically missing.

Target projects for local validation:

`PXD009708 PXD020362 PXD020537 PXD020805 PXD041234 PXD043839 PXD045319 PXD045840 PXD050529 PXD056432 PXD066833 PXD072594`

A focused unit test covers `not applicable`, whitespace-padded `N/A`, preservation of a concrete biological replicate, and preservation of the same token in a non-targeted organism column.

## Local verification

Using the rebuilt release binary, all 12 targets had zero `not applicable` and zero `not available` biological replicate cells afterward. Before/after counts were:

| Project | Before NA | After NA | Before unavailable | After unavailable |
|---|---:|---:|---:|---:|
| PXD009708 | 18 | 0 | 0 | 0 |
| PXD020362 | 9 | 0 | 0 | 0 |
| PXD020537 | 46 | 0 | 0 | 0 |
| PXD020805 | 32 | 0 | 0 | 0 |
| PXD041234 | 42 | 0 | 0 | 0 |
| PXD043839 | 64 | 0 | 0 | 0 |
| PXD045319 | 36 | 0 | 0 | 0 |
| PXD045840 | 1 | 0 | 0 | 0 |
| PXD050529 | 12 | 0 | 0 | 0 |
| PXD056432 | 24 | 0 | 0 | 0 |
| PXD066833 | 26 | 0 | 0 | 0 |
| PXD072594 | 48 | 0 | 0 | 0 |

Three unrelated passing projects (`PXD000006`, `PXD000009`, `PXD000082`) were byte-identical against the preserved previous release binary.
