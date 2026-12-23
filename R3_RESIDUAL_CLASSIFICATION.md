# R3 Residual Classification: are the 188 failures fixable?

Baseline: r3/integration2 = **812 PASS / 188 FAIL** (full-1000 Codon validator).
Question asked: of the 188, which are genuine extraction/staging gaps (evidence present,
agent fails to use it) vs genuinely hard (project evidence present but no per-row binding)
vs genuinely absent (no evidence at any level)?

Method: for every failing accession/field, inspected the real sources: PRIDE project
snapshot (`snap188/<PXD>.json`), staged search parameters
(`r2_stage5/search_parameters/<PXD>/*row_metadata*.tsv`), evidence bundle
(`r2_stage5/evidence/<PXD>.evidence.json`), and the emitted SDRF columns.

## Verdict summary

| Bucket | Count (approx) | Nature |
|---|---|---|
| A. Extraction/staging gap, CLEAN fix | ~12 field-fixes -> ~11 single-field PASS | evidence present, not wired into late pass |
| B. Hard: project evidence present, no per-row binding | ~90 | needs sample table / per-file identity |
| C. Genuinely absent | ~60 | no enzyme/label/organism evidence at any level |
| D. Validator-ontology-blocked | 1 (PXD003797 Thermolysin) | correct value exists, cache lacks term |

## A. CLEAN extraction/staging gaps (being fixed, workers r3-extractfix + r3-labellf)

### A1. Uniform deposited search-param enzyme (cleavage) — 6 accessions
`r2_stage5/search_parameters/<PXD>/<PXD>.depositedsearch.search_params.row_metadata.tsv`
carries per-file `CLE=<enzyme>` but it is NOT present in `<PXD>.evidence.json` (confirmed:
`trypsin`/`cle=` absent from PXD001049 evidence.json), so the late pass emits `not available`.
The enzyme is UNIFORM across all deposited search rows, so project-wide assignment is safe.

- PXD001049 -> Trypsin (MS:1001251)  [SINGLE-FIELD -> PASS]
- PXD010164 -> Trypsin/P (MS:1001313) [SINGLE-FIELD -> PASS]
- PXD013774 -> Trypsin/P (MS:1001313) [SINGLE-FIELD -> PASS]
- PXD006181 -> Trypsin  (multi-field: also label)
- PXD009164 -> Trypsin  (multi-field: also organism)
- PXD011886 -> Trypsin  (multi-field: also organism, label)

### A2. Unambiguous single-mode acquisition — 1 accession
- PXD050240 experimentTypes=['diaPASEF'] (diaPASEF IS DIA by definition); 28/48 rows left
  `not available`. Fill DIA (PRIDE:0000450) project-wide. [SINGLE-FIELD -> PASS]

### A3. Positive label-free quant evidence (label) — 7 accessions
PRIDE snapshot explicitly declares a label-free-only `quantificationMethods` (positive
evidence, NOT inference-from-absence); comment[label] left unresolved. Fill
`NT=label free sample;AC=MS:1002038` (confirmed canonical; 1755 passing rows already use it).
- PXD005253 (Peptide counting), PXD007237 (Spectrum counting), PXD007965 / PXD032830 /
  PXD042070 (MS1 intensity label-free), PXD007991 / PXD024091 (Label free). All SINGLE-FIELD -> PASS.

Expected net from bucket A: +11 single-field PASS (812 -> ~823), plus cleavage resolved on
3 multi-field projects. Pending worker validation + zero-regression full-1000 check.

## B. Hard: project evidence present, requires per-row binding (mostly NOT recoverable)

- **Organism (37 of 38):** every one is a genuinely multi-organism project (e.g. human+mouse
  spike-in, host+pathogen, multi-species ancient-protein panels). Project declares 2-7
  organisms; assigning the right species per row needs a per-file FASTA/sample table that is
  not in the deposited metadata. The dedicated organism lane already mined these and recovered
  only 2/40. Broadcasting one organism would be fabrication. (PXD011886 has no organisms[] at all.)
- **Instrument (all 19):** every one declares 2-3 instruments; per-row instrument needs raw-file
  headers. The acqinstr lane already applied raw-header evidence where present; the remainder
  have no per-file instrument signal. Fail-closed is correct.
- **Label isotope/isobaric (~23):** TMT/iTRAQ/SILAC/ICPL/dimethyl/AQUA declared at project
  level, but comment[label] needs the per-channel assignment (which sample = TMT126 vs 127).
  Project-level "TMT" does not identify the channel per row.
- **Acquisition mixed-mode (~15):** experimentTypes lists BOTH DDA and DIA (or ambiguous
  "Shotgun proteomics"); partial rows resolved from raw headers, the rest are genuinely
  ambiguous without per-file acquisition evidence.
- **Technical replicate (7 single-field) + bio replicate / fraction:** fraction and bio are
  already resolved; only technical replicate is missing. BUT the methods explicitly state
  "technical triplicates/quadruplicates", "analytical replicate", "in triplicate" etc.
  (verified in evidence.json). The project DID run technical replicates, so assigning "1" to
  every row would be wrong for the replicate-2/3 rows. No per-row replicate mapping exists ->
  correctly fail-closed. NOT a clean win.

## C. Genuinely absent (no evidence at any level)
- **Cleavage (~26):** no deposited search-param enzyme (no `CLE=`), no enzyme in publication
  methods text. Enzyme is unknown from the deposited record.
- Various label/organism rows where neither project metadata nor files carry the value.

## D. Validator-ontology-blocked
- **PXD003797 Thermolysin (MS:1003979):** correct, evidence-backed value, but the validator's
  psi-ms cache lacks the term, so it cannot pass regardless. Upstream ontology refresh needed.

## Honest bottom line
Yes, a real subset (~bucket A, ~11 single-field PASS) is fixable and WAS being missed: the
deposited enzyme and label-free quant evidence are present in the deposited record but were not
wired into the late passes. The large majority of the remaining 188 are NOT extraction bugs:
they are multi-valued projects lacking the per-row binding needed to place a specific value on
a specific sample, where any single fill would be fabrication. Those are correctly fail-closed.
