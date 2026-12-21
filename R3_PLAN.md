# Round 3 plan: push Full C from 801 -> 1000 passing SDRFs

Date: 2026-12-21. Coordinator: palmtree. Swarm model: `openai-oauth@openai-ebi:gpt-5.6-luna`
(EBI GPT-lune 5.6). NEVER use astra or fable models.

## Goal

All 1000 random PRIDE SDRFs PASS the external container validator, with values that are
CORRECT and evidence-backed (provenance recorded), not placeholder hacks. Baseline to beat:
Full C = 801/1000 (integration HEAD 8cdf5be).

## Honest framing (read first)

The round-2 effort already concluded that many remaining cells are *evidence-limited* and
the compiler deliberately abstains (fail-closed). Closing the last 199 is therefore NOT a
code-only task. It requires NEW evidence mined from deeper sources, correct ontology
canonicalization, and legitimate SDRF-spec structural defaults. Where the spec genuinely
permits a default (e.g. technical replicate = 1 / fraction identifier = 1 for a
non-replicated, non-fractionated design) we apply it with documented justification. We do
NOT invent biological values. If, after exhausting sources, a cell cannot be resolved with
evidence or a spec-legal default, we report it as genuinely unrecoverable rather than
fabricate. The target is 1000; the hard constraint is correctness.

## The 199 remaining failures (final Full C, r2_errors/r2_int_full_c_upload.tsv)

| Field | Accessions | Lane | Primary strategy |
|---|---:|---|---|
| comment[label] | 61 | label | per-channel TMT/iTRAQ/SILAC/dimethyl/18O mapping from sample tables, mqpar, publication; study-specific label-free evidence; correct PRIDE label terms |
| comment[cleavage agent details] | 59 | cleavage | enzyme from mqpar.xml / parameters.txt / MSFragger / PD / mzIdentML Enzymes / publication methods; correct MS ontology (Thermolysin=MS:1003979); abstain only when truly ambiguous |
| characteristics[organism] | 40 | organism | per-row organism for multi-organism projects (filenames, sample tables, FASTA/search DB, protocol); canonical NCBITaxon label lookup for strain names; fix Candida glabrata / Mycoplasma pneumoniae ontology |
| comment[proteomics data acquisition method] (19) + comment[instrument] (19) | 35 unique | acqinstr | raw-header mining for remaining uncovered files on Codon; vendor/extension + experimentTypes/keywords where spec-legal; exact instrument aliases only |
| comment[technical replicate] (30) + characteristics[biological replicate] (15) + comment[fraction identifier] (13) | 31 unique | repfrac | SDRF-spec structural defaults where the design supports them, with source-identity provenance; never blanket-fill |
| characteristics[cell type] (1) + characteristics[organism part] (1) | 2 | ontology | canonicalize compound free-text (PXD033053 cell type, PXD033621 organism part) to valid ontology terms, split per row if needed |

Accession lists: `r3_<lane>.acc`. Full failing set: `r3_all_failing.acc`.

## Lanes and worktrees (each worker owns ONE worktree, branched from 8cdf5be)

- cleavage  -> wt-r3-cleavage  (r3/cleavage)
- label     -> wt-r3-label     (r3/label)
- organism  -> wt-r3-organism  (r3/organism)
- acqinstr  -> wt-r3-acqinstr  (r3/acqinstr)
- repfrac   -> wt-r3-repfrac   (r3/repfrac)
- ontology  -> wt-r3-ontology  (r3/ontology)

## Hard rules (every lane)

1. Work ONLY under `/home/singjc/.jcode/scratch/sdrf1000`. Do NOT push. Do NOT edit other
   worktrees or the shared evidence snapshots (`r2_stage5`, `r2_pubstage/evidence`) in place.
   If you stage NEW evidence, write it to a NEW sibling dir and record a manifest.
2. Never invent values. Every filled value must trace to evidence (source path/URL) OR an
   explicit, documented SDRF-spec default/negative-evidence rule. Record provenance so it is
   auditable (adjudications/trace + a TSV of claims with exact row/file scope + source).
3. Fixes MUST be reachable from the deterministic late passes in
   `crates/pride-scp-sdrf/src/lib.rs` (`rerun_sdrf_late_passes` ->
   `apply_late_cleavage` / `apply_late_label*` / `apply_late_organism_canonical` /
   `apply_late_acquisition_method` / `apply_late_instrument_rows` /
   `apply_evidence_backed_biological_replicate` / replicate+fraction passes). This is the
   real-run safety net, not test-only code.
4. Add/extend unit tests. Run `cargo test -p pride-scp-sdrf` with your own
   `CARGO_TARGET_DIR=$PWD/target` to avoid lock contention.
5. Prove it on YOUR lane accessions with the OFFLINE harness, which is the only accepted
   number source (builds your branch, runs `pride-scp sdrf-late-pass` on the baseline draft +
   evidence, uploads, container-validates on Codon):
   `./late_pass_offline_v2.sh <your-worktree> r3_<lane>_vN r3_<lane>.acc r2_stage5/evidence`
   then score: `python3 r2_score.py r3_<lane>_vN r3_<lane>.acc`
   (Validation runs on Codon: `parse_sdrf validate-sdrf -s <f> --use_ols_cache_only`.)
6. Report back: branch, commits, tests, before/after PASS counts on your lane accessions,
   remaining residuals with the reason each is genuinely unrecoverable (if any).

## Validator facts (do not relearn the hard way)

- Ontology cells match by LABEL (case-insensitive) against the container OLS cache
  (`~/.cache/sdrf-pipelines/ontologies/<onto>.parquet`, primary labels only, no synonyms).
- `NT=...;AC=...` raw strings FAIL unless the NT label is itself the current primary label.
  Bare accessions fail. Labels containing ` = ` fail. Use nearest valid ancestor + provenance.
- PRIDE label vocab includes dimethyl0/2/4/6/8, 18o light/heavy, label free sample
  (MS:1002038); acquisition DDA=PRIDE:0000627, DIA=PRIDE:0000450, PRM=0000629, SRM=0000630.
- Validator cache label exports on Codon:
  `/nfs/research/juan/singj/validator_cache_{ncbitaxon,pride,psi-ms}.tsv`.

## Evidence sources per accession (frozen snapshot `r2_stage5/evidence/<PXD>.evidence.json`)

Keys: raw_files, study_design, metadata_scaffold, evidence, manuscript_sources,
annotation_sources, template_context. Plus `r2_stage5/search_parameters/<PXD>/` (mqpar etc.)
and `r2_pubstage/evidence` (Europe PMC JATS/abstracts). On Codon the run root has
bundle/snapshot/projects/<PXD>.json and per-accession annotations.

## Coordinator (self) responsibilities

- Phase 2: merge lane branches into a fresh `r3/integration` (from 8cdf5be), build once,
  run the FULL 1000 offline+Codon validation, score vs the 766 reference and vs 801.
- Audit EVERY changed cell (full_c-style by-field + by-file diff). Reject any wrong value;
  send specific corrections back to the owning lane. No regression may be "fixed" by
  restoring an incorrect uniform value.
- Iterate until 1000 PASS or the residual set is provably unrecoverable without fabrication.
