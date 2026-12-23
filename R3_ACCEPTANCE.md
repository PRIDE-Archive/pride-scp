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

---

## R3.1 extraction-gap follow-up (gpt-5.6-luna workers) — FINAL: 823/1000

After the 188-residual classification (see R3_RESIDUAL_CLASSIFICATION.md), two confirmed
evidence-present-but-unextracted subsets were fixed by EBI gpt-5.6-luna swarm workers and
merged into `r3/integration3` (HEAD `8682bd1`).

Authoritative Codon full-1000 validation (lane r3_integration3_v2, SLURM job 60373296):
- **PASS = 823 / 1000** (FAIL 177).
- vs r3/integration2 (812): **net +11, ZERO regressions**.
- Rust tests: 659 passed, 0 failed, 2 ignored.

### Changes (all evidence-backed, reachable from rerun_sdrf_late_passes)
1. cactus `dd3ea4b` — cleavage + acquisition extraction gaps:
   - Uniform deposited search-param enzyme (`CLE=` in r2_stage5/search_parameters row_metadata,
     previously skipped because its project-scoped claim has an empty data_file column and was
     never loaded into evidence.json). Applied project-wide only when the deposited enzyme is a
     single uniform value. New PASS: PXD001049 (Trypsin), PXD010164/PXD013774 (Trypsin/P);
     cleavage also resolved on PXD006181/PXD009164/PXD011886 (still fail other fields).
   - Unambiguous single-mode acquisition: project experimentTypes[*].name = diaPASEF (=DIA by
     definition) with no DDA term -> DIA (PRIDE:0000450). New PASS: PXD050240.
2. sunflower `c126a7f` — label-free from exclusive PRIDE quantificationMethods[*].name
   (positive evidence, not inference-from-absence) -> NT=label free sample;AC=MS:1002038.
   New PASS: PXD005253, PXD007237, PXD007965, PXD007991, PXD024091, PXD032830, PXD042070.
3. coordinator `8682bd1` — made the label-free fill ADDITIVE (OR with the pre-existing
   explicit_label_free && !reagent_present path) to fix 2 regressions introduced by step 2
   (PXD004270 no quantificationMethods; PXD042261 method 'TIC' outside the allowed label-free
   set) where a working 'label free sample' had dropped to 'not available'. Both now PASS.

### Honest residual position (177 FAIL)
Per R3_RESIDUAL_CLASSIFICATION.md, the remaining failures are dominated by multi-valued
projects lacking per-row binding (multi-organism, multi-instrument, isobaric/isotopic
per-channel labels, mixed DDA+DIA, technical-replicate designs with explicit-but-unmappable
replicate wording) plus genuinely evidence-absent cells. Filling any of these would require
fabrication, so they remain fail-closed. PXD003797 stays validator-ontology-blocked (Thermolysin
MS:1003979 absent from the validator psi-ms cache).

---

## R3.2 Tier-1 deep-mine follow-up — FINAL: 824/1000

Two gpt-5.6-luna workers deep-mined already-fetched evidence (no new downloads):
- **organism per-file FASTA (blossom, db7eddb):** 0 gain. The 38 multi-organism fails are
  genuine mixtures searched against COMBINED multi-species databases (xenograft/host-pathogen);
  no per-file species exists, so fail-closed is correct. Branch NOT merged (zero effect).
- **cleavage text/search-enzyme (hibiscus, 85a9120):** +1. Of 17 candidates whose evidence
  text names an enzyme, 15 stayed fail-closed (ambiguous/parallel digests). Two had explicit
  search_cleavage_agent claims (NT=Trypsin;AC=MS:1001251): PXD010093 (single-field -> PASS) and
  PXD009164 (multi-field, still fails organism). Merged into r3/integration4.

Authoritative Codon full-1000 (lane r3_integration4_full, SLURM 60390707):
- **PASS = 824 / 1000**, net +1 vs integration3 (823), ZERO regressions. 662 Rust tests pass.

### Where the remaining 176 stand (how to fix, honestly)
Tier-1 (mine already-staged evidence) is now EXHAUSTED. The remaining failures need either:
- NEW external data from PRIDE: raw-file headers (instrument model + DDA/DIA scan type for the
  ~19 instrument / ~18 acquisition fails) and author sample/channel tables or mzTab
  (per-channel TMT/iTRAQ labels, per-row organism in mixtures, per-row technical replicate).
- Or they are genuinely unrecoverable without fabrication (mixtures with no per-file species,
  "technical triplicate" prose with no row mapping, fraction designs) and must stay fail-closed.
- PXD003797 remains validator-ontology-blocked (Thermolysin MS:1003979 absent from the cache).

824/1000 is the evidence-backed ceiling for the currently-staged data. Going higher requires a
Tier-2 raw-header/sample-table fetch from PRIDE.
