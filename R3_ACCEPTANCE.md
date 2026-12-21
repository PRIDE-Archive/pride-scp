# Round 3 acceptance checkpoint, December 21, 2026

## Result

- Integration branch `r3/integration2` HEAD `9f8f8ef` (merge of the six r3 lanes from `8cdf5be`).
- Full-1000 Codon container validation (`r3_int_full_b`): **812 PASS / 188 FAIL**.
- Reference comparisons: **+46 vs the 766 reference**, **+11 vs Full C (801)**.
- Rust suite: 656 passed, 0 failed, 2 ignored. Merge was conflict-free.
- Evidence snapshot unchanged: `r2_stage5` (manifest SHA256 `6f9f047b...`). No pushes. All work under `$S`.

## What changed vs Full C (801 -> 812)

Newly passing (evidence-backed): organism ontology canonicalization (PXD014125 Candida glabrata,
PXD022356 Mycoplasma pneumoniae), free-text ontology (PXD033053 cell type, PXD033621 organism
part), cleavage `unspecific cleavage` MS:1001956 (PXD019887), recovered cleavage/replicate
(PXD043546, PXD049698, PXD055866, PXD004808, PXD012689, PXD026895, PXD068881), spec-legal
technical-replicate defaults for single-injection designs, plus several organism/acquisition
canonicalizations (raw `NT=...;AC=...` -> plain primary label).

One regression class was introduced then fixed: the repfrac "constrain defaults" commit dropped
`technical replicate = 1` on four single-injection designs (PXD006578, PXD010092, PXD023457,
PXD027196); commit `145382f` restored the spec-legal default and all four now pass.

## Remaining 188 failures (r2_errors/r3_int_full_b.tsv)

| Field | Accessions |
|---|---:|
| comment[label] | 61 |
| comment[cleavage agent details] | 58 |
| characteristics[organism] | 38 |
| comment[instrument] | 19 |
| comment[proteomics data acquisition method] | 19 |
| characteristics[biological replicate] | 15 |
| comment[technical replicate] | 12 |
| comment[fraction identifier] | 12 |

152 fail on exactly one field; 36 on multiple.

## Why these are the evidence-backed ceiling (not fabrication)

The lanes DO fire (label changed cells on 20/61, cleavage on 7/59), but produce partial per-row
fills: rows with evidence get values, rows without stay `not available`. The validator requires a
value on EVERY row, so partial fills still fail the accession.

- label (61): all 61 have NO structured quantificationMethods. Per the project's own standard
  (BRIEF.md): labels require per-channel row mapping; generic `isotope labeling` is explicitly
  insufficient. The per-sample channel-to-row mapping is not recoverable from available sources,
  so these stay fail-closed. The 15 label "regressions" vs the 766 reference are the reference's
  own generic `isotope labeling` placeholders, which violate that standard; abstaining is correct.
- cleavage (58): 44 of the single-field cases have zero enzyme evidence on any row. PXD003797 is
  validator-ontology-blocked (the container psi-ms cache has no Thermolysin term at all).
- organism (38): mostly multi-organism projects with no per-row organism evidence; a few partial
  (e.g. PXD020395 resolved 954/958 rows; remaining SILAC runs lack species evidence).
- acquisition/instrument (19/19): partial raw-header coverage; fail-closed on uncovered files,
  never broadcast.
- replicate/fraction (15/12/12): no row-level replicate/fraction identity in evidence.

Reaching a literal 1000 would require either fabricating per-row values, or emitting generic
placeholder terms that pass the validator but violate the documented correctness standard
("correct and evidence-backed, not placeholder hacks"). Neither was done.

## Conclusion

The safest fully evidence-backed result is **812/1000** at `r3/integration2` `9f8f8ef`
(+46 over the 766 reference, +11 over Full C). The remaining 188 are genuinely evidence-limited
at the row level. No pushes were made; all artifacts are under the scratch directory.
