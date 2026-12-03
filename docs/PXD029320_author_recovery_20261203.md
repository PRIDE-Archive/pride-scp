# PXD029320 author-table recovery, 2026-12-03

## Executed changes

Native evidence extraction previously retained only the head and tail of long
project protocols. Commit `c86f14f` retains bounded middle continuations too, fixes
UTF-8 byte-budget overflow, and tests normalization, budget, and tail priority.
Its library suite passed with 418 tests and one ignored test.

`tools/recover_reticle_author_rows.py` fetches the small RETICLE author mapping
tables at immutable revision `80bfd8e337725b6e22779d060a330c92ccd37e0c`.
Every downloaded table is checked against its Git blob ID. The extractor joins
`results/scMS/*/meta.txt` to the corresponding `data/*/file_sample_mapping.txt`
using exact RAW identity, plate, and sample. It rejects unmatched RAWs, ambiguous
joins, duplicate reporters, invalid wells, conflicting concrete metadata, and
non-cell reporter channels assigned a cell well. It never derives biology from
RAW filename tokens or invents replicate numbering.

This is a project-specific recovery pre-step. Its output is supplied to the
native agent through `--resolved-sdrf-dir`. It does not add general automatic
internet discovery to the native CLI.

The optional deposited project JSON is phrase-checked before applying preparation
fields, and only exact well-mapped rows receive single-cell status, one cell per
well, FACS, and trypsin. Unknown reporter roles remain unknown. Reporter labels
use canonical PRIDE identifiers accepted by the pinned validator, with TMTpro
chemistry retained separately in the extracted observations.

## Reproduction

```sh
python3 -m unittest discover -s tests -p test_reticle_author_rows.py -v
python3 tools/recover_reticle_author_rows.py --fetch \
  --source-root work/pxd029320_recovery_20261203/refetched-author-sources \
  --source-tree work/pxd029320_recovery_20261203/refetched-author-tree.json \
  --candidate work/pxd029320_recovery_20261203/PXD029320.v177-baseline.sdrf.tsv \
  --project-json work/codex_curation_batch_v1/workspaces/PXD029320/inputs/snapshot_refresh/projects/PXD029320.json \
  --output-dir work/pxd029320_recovery_20261203/final-recovered
```

All 13 network-free extractor tests passed. Automatic pinned-source fetching and
full recovery were also executed successfully against real author tables.

## Observed results and limitations

- Input: 97 RAW rows from the actual v177 candidate.
- Exact mappings: 58 RAWs, 928 reporter observations, 812 distinct plate/well IDs.
- Output: 967 provisional rows, retaining all 97 RAW identities.
- 39 RAWs remain unexpanded, and 116 reporter observations lack cell wells.
- Biological replicate numbering is not established by a plate/well identity.
  Technical replicate and fraction semantics are also not established by these
  tables. Existing baseline values for untouched fields are not newly verified.
- No submission-ready claim is made. The summary explicitly records
  `submission_ready: false`.

The candidate was staged separately at
`/nfs/research/juan/singj/PXD029320_AUTHOR_RECOVERY_20261203_v181/recovered/PXD029320.sdrf.tsv`.
The pinned `parse_sdrf validate-sdrf` single-cell validator ran with full cached
ontologies and without skipping ontology checks. Home quota initially blocked
ontology initialization. Redirecting HOME and XDG_CACHE_HOME to the isolated
project package fixed that infrastructure issue without deleting user data.

After canonical reporter-label correction, validation still fails on biological
replicate values and missing cleavage/cell identifiers in unresolved rows. It
reports no reporter-label ontology errors. Detailed output is retained in
`validation/recovered-canonical.stdout` and `.stderr` in the package.
This is evidence recovery, not a passing accession or an updated 23-project score.

## Native agent integration

The first native run used commit `c86f14f`, binary SHA256
`46348c5ac80f5c6e7003625f2e700ff060ed1714e0ac4ae4e74183b9fc3ccf6a`,
and Slurm job `47916593`. It completed in 4m12s of agent execution. The process
succeeded, but the draft did not pass validation: six reported issues concern
biological replicate values and unresolved cell identifiers, including repeated
validator modes. All 967 rows and all 97 RAW identities survived compilation.
An exact comparison of RAW, reporter, source name, and cell identifier confirms
that all 812 recovered cell mappings were preserved.

That execution exposed another native ingestion defect: source-row excerpts
filled the evidence budget before project protocols were added. Commit `ea9d009`
reserves a quarter of the pre-project evidence packet for project metadata,
without truncating full source-table reads. Its 967-row/long-Unicode-protocol
regression verifies both source mappings and middle protocol retention under
item and byte limits. The complete native suite passed with 419 tests and one
ignored test. The second targeted run, Slurm `47929933`, completed with the same
six validation issues. It recovered project evidence, but alphabetically earlier
CV bookkeeping exhausted the item cap after only the protocol head was retained.
Commit `f574717` prioritizes the preparation protocol ahead of these leaves.
The regression now includes 50 CV objects before the protocol, and the complete
native suite again passed: 419 tests, one ignored.

Protocol-priority targeted run `47936247` uses commit `f574717`, with the debug-profile
acceptance binary SHA256
`ddc119a6cda1d562d5644de548bb90541b34153588fe63240065b809c359be8a`.
Real evidence-packet assertions passed: 128 initial items, 51,790 UTF-8 bytes,
67 source-row excerpts, 40 project items, and two protocol continuations.
Both trypsin preparation and diluted-standard methods are now present. Dynamically
read agent context is separate from the bounded initial evidence packet.
Run `47936247` completed with 967 rows, 97 RAWs and all 812 exact recovered
RAW/reporter/source/cell identities preserved. It still failed validation with
six reports, so no passing accession or new full-run pass count is claimed.

## Additional source-safety defect exposed by output auditing

The recovered input explicitly retains unknown biological replicates for the
812 mapped cells. Comparing actual native outputs exposed an older compiler
fallback that replaced those unknowns with trailing source-name numbers: for
example `plate3_M5` became biological replicate `5`. These are well coordinates,
not source-backed replicate definitions. The inference appeared in both audited
native outputs. The agent itself recorded biological replicate
semantics as unresolved, so this was deterministic compiler behavior, not a
supported agent decision. Existing concrete source replicate values must remain
untouched, and missing definitions must remain unresolved.
Commit `e1733b1` removes this biological-replicate fallback for imported SDRFs.
Regressions preserve unknowns for `plate3_M5` and `plate3_E21`, while retaining
explicit source replicate values. The full suite passed: 420 tests, one ignored.
The technical-replicate and fraction fallbacks are unchanged by this narrow fix.

The native compiler also filled trypsin values in previously unresolved rows.
The preservation check is not an endorsement of those additional assignments:
only the 812 well-scoped preparation claims have been verified here. Unresolved
reporter/standard roles and replicate semantics still need source closure.

## Final source-safety acceptance

Slurm job `47947923` ran commit `e1733b1` in the isolated package
`/nfs/research/juan/singj/PXD029320_AUTHOR_RECOVERY_20261203_v184`.
The debug-profile acceptance binary SHA256 was
`36f4a2b602651db92fa61832ba8a57a03533cf639595e563ea9f6432f2831e2f`.
The real native run and subsequent assertion/download task completed successfully.
This means the execution and preservation checks passed, not that the SDRF passed.

Observed native output:

- 967 rows and all 97 input RAW identities preserved.
- All 812 exact RAW/reporter/source/cell mappings preserved.
- All 812 source-unknown biological replicates remain `not available`, with no
  well-number substitution. The other 155 baseline values remain `not applicable`.
- Initial evidence packet: 128 items and 51,790 UTF-8 bytes, with the preparation
  protocol continuations retained and both trypsin and diluted-standard methods.
- 155 rows still lack cell identifiers.
- Validation failed with eight reports: four `external_validator_biological_replicate`,
  two `external_validator_cell_identifier`, and two `external_validator_failure`
  reports from the unresolved cell-identifier pattern checks.

The increase from six to eight reports is the expected exposure of unresolved
biological replicates after removing fabricated values. It is not a passing
result and must not be hidden by restoring unsafe inference. Defining biological
replicates and resolving reporter/standard roles and identifiers remains necessary.
The 116 reporter observations without wells and 39 unexpanded RAW rows must not
be relabeled as single cells merely to satisfy the single-cell validator.

Acceptance details are saved as `native-source-safety-acceptance.json` in the
remote package and `work/pxd029320_recovery_20261203/native-v184-acceptance.json`
locally. Full native artifacts are retained in the remote `output-agent` and local
`work/pxd029320_recovery_20261203/native-v184` directories. Final local checks passed:
420 Rust library tests, one ignored test, 13 extractor tests, formatting, and diff
checks. No fresh full-23-project pass count is claimed.

## Further source-role and scope repairs, 17:58 UTC

The earlier counts above are historical, not the current recovery ceiling.
Commits `54307a3` and `535fc6c` recover all 39 standard RAW roles: 36 exact
rows in the author's two diluted-standard mapping tables and three literal
close-out mappings in the pinned author notebook. Notebook code is parsed with
AST and never executed. The deposited preparation protocol independently
supports 58 pooled TMT126 carrier rows. The 812 exact single-cell mappings are
unchanged. All 97 RAW identities remain present, and all RAW roles now have an
author source. There are still 58 TMT127C observations with no supported physical
sample role. They have not been relabeled as cells, blanks, or controls.

Commit `014d409` closes a native scope bug: when an imported table has enzyme
values on some rows and missing values on others, a project-level trypsin claim
must not be broadcast into those unknown rows. Commit `84ffea0` separately
recovers trypsin for pooled carriers only when their own preparation sentence
supports it. The resulting provisional table has 870 source-supported trypsin
rows, and 97 rows whose enzyme remains unknown. The complete Rust library suite
passes with 421 tests and one ignored test. All 26 Python adapter tests pass.
These are regression and candidate checks, not a new passing native result.

A newly retrieved primary manuscript, DOI `10.1016/j.mcpro.2022.100219`, explicitly
identifies the measured real single cells as biological replicates in
“Experimental Design and Statistical Rationale.” This changes the available
source evidence, not the generic rule against deriving biological replication
from plate/well names. The institutional publisher PDF has SHA256
`f9e6cdf84ec8fefd9dd49c3c120c6b5e6ecfa724a4ec6eeceab5889d30a8723a`.
The local `pdftotext -layout` extraction has SHA256
`c67b478690d6bcb0aed3cd85bd9bfc119e7a50b26f7e35ce599450b124920ded`.
Source URL and hashes are recorded under
`work/pxd029320_recovery_20261203/manuscript/source_manifest.json`.

Source-gated canonical labels for those explicitly author-defined units are now
being implemented. No numeric well suffix, encounter order, or arbitrary claim
text is accepted as proof of replication. An isolated v185 package is staged,
but no native acceptance or passing SDRF result is claimed before that rerun.

## Primary-source unit recovery and native v185 outcome, 18:10 UTC

Commits `151d6f1` and `9c597d2` implement the optional `--manuscript-text`
proof gate. The reviewed primary manuscript extraction must match its pinned
SHA256 and explicitly establish biological replication. Exact author-defined
plate/well identities then receive globally unique canonical labels `1..812`.
These are generated SDRF indices for supported experimental units, not original
author replicate numbers and not numbers inferred from well suffixes. The
observation sidecar records the source proof and generated-index provenance.
Repeated occurrences of an identified cell retain the same label. Standards,
carriers, and unresolved reporters do not receive single-cell unit indices.
The generic native well-number inference remains disabled.

Real native Slurm job `47963079` completed with exit `0:0` using native commit
`014d409` and debug binary SHA256
`d01b649581d4e40ee2d6c0a7130bcd89e94540d77fd01ec36ea644d7341b3940`.
Its isolated package is
`/nfs/research/juan/singj/PXD029320_AUTHOR_RECOVERY_20261203_v185`.
The source-preservation acceptance checks passed:

- All 967 rows and 97 RAW identities survived.
- All 812 exact cell mappings and source-defined biological unit indices survived.
- Roles remained 812 single-cell, 39 standard, 58 carrier, and 58 unresolved.
- The 58 unresolved reporters retained unknown cell identities and biological units.
- The 97 source-unknown enzyme assignments remained unknown, without fallback
  from project-level preparation claims.
- Initial evidence remained within budget: 128 items and 51,787 UTF-8 bytes.

External validation still failed. Nine repeated reports across template and
ontology modes concern biological replicate, cleavage agent, and cell identifier
fields, including the unresolved identifier pattern check. In particular, the
biological-replicate complaint is now about `not applicable` in non-single-cell
rows, not missing indices on the 812 supported single cells. These validator
reports must not be misreported as nine distinct missing scientific facts.

## Scoped standard preparation citation chain, 18:11 UTC

Commit `3807bde` adds optional `--reference-manuscript-text` support. Both primary
manuscript extractions must match reviewed SHA256 values. The RETICLE preparation
section explicitly reuses the reference-7 MS3 reference preparation for its
diluted standard. Reference 7, DOI `10.1038/s41467-021-23667-y`, explicitly connects
that bulk preparation to the trypsin-treated booster preparation. The current
deposited protocol also must contain the independently checked carrier
preparation context. Search-engine enzyme settings alone are not sufficient.

Reference-7 publisher PDF SHA256:
`748ef0f37643e191f49edfd57619328050a3c080be49def0efbf47dbe93473a7`.
Its reviewed `pdftotext -layout` extraction SHA256:
`50080e3642024e50439e7d445836b0b6dd47ac48633cce08dd2de953e2ab83ce`.
Source locations and the explicit citation chain are recorded in
`work/pxd029320_recovery_20261203/manuscript/standard_preparation_source_manifest.json`.

Independent focused tests passed: 33 tests. Comparing real v185 and v186 inputs
shows exactly 39 changed fields, all standard-row cleavage-agent values. No
identity, role, replicate, cell identifier, or other field changed. The new
candidate contains 909 supported trypsin assignments and 58 unresolved enzyme
assignments, all in the unassigned reporter group. Its SHA256 is
`06cbe0266ca6a653e458fc85fa7a701eb62b4f030e430854f8bb94ac205b3447`.

To reproduce the latest recovery, use the earlier command with both additional
options, pointing to the reviewed local extractions:

```sh
--manuscript-text work/pxd029320_recovery_20261203/manuscript/reticle-primary.txt \
--reference-manuscript-text work/pxd029320_recovery_20261203/manuscript/schoof-2021-primary.txt
```

Final native acceptance job `47968315` was submitted once against the separate
v186 package after verifying candidate, adapter, binary, and both manuscript
hashes remotely. No native v186 passing result is claimed before that job and
its source-preservation audit finish. This remains a source-specific recovery
step feeding the native agent, not autonomous general-purpose web discovery.

## Separate diagnostic: recovered single-cell rows pass, 18:13 UTC

A read-only projection of the completed v185 native artifact selected exactly
its 812 rows whose supported sample role is `single cell`. No field values were
changed. The pinned external single-cell validator passed this diagnostic with
`--use_ols_cache_only`, including ontology checks: exit `0`, no errors, and the
validator's success message. The source artifact SHA256 is
`8783ca0cfb1e9ead1f1b254b1d4c3b55384423bba1597d250952f5983b2c2308`.

This verifies the recovered single-cell branch, not the complete accession.
The other 155 rows remain in the full native artifact. They were excluded only
from the explicitly named diagnostic, not silently removed from a submission
candidate. Full-project readiness is still false. The diagnostic and its exact
command are retained under the v185 package's `diagnostic-single-cell-only/`
directory. The 58 unassigned 127C reporter observations still need source-backed
role/material mapping, and the validator still rejects non-single-cell
`not applicable` biological-replicate values in the complete table.

## Final native v186 outcome, 18:19 UTC

Slurm job `47968315` completed `0:0` in 6m20s. The strengthened native audit
passed: all 967 rows, 97 RAW identities, 812 cell mappings and biological-unit
indices, 39 standards, and 58 carriers survived. All 909 source-supported
trypsin assignments remained exact, and all 58 unsupported enzyme assignments
remained unknown. No unresolved cell identity or biological unit was invented.
The evidence packet stayed at 128 items and 51,787 UTF-8 bytes.

The complete SDRF still does **not** pass external validation. The nine repeated
reports have the same codes as v185, despite reducing unknown enzymes from 97
rows to 58. Counts of validator messages are therefore not a measure of the
number of repaired rows. Exact unresolved row groups in the final native output:

| Group | Rows | Remaining validation-relevant state |
| --- | ---: | --- |
| Single cells | 812 | Supported identities and biological units preserved; the independent single-cell-only ontology diagnostic passes. |
| Standards | 39 | Enzyme now source-supported; biological replicate remains `not applicable`, which the pinned single-cell template rejects. |
| Pooled carriers | 58 | Carrier identities, pooled biological-unit value, and scoped enzyme are preserved. |
| Unassigned TMT127C observations | 58 | Physical sample role, cell identity, and enzyme remain unsupported; baseline biological replicate remains `not applicable`. |

The author analysis excludes both 126 and 127C before single-cell analysis, but
this alone does not prove whether the 127C material is a blank, reference,
carrier, or unused measurement channel. A statement about empty 127C in the
different diluted-standard layout is not evidence for these single-cell runs.
The 58 observations remain in the full candidate, rather than being silently
dropped or given guessed metadata to obtain a validator pass.

The remaining source clarification must identify the physical role of 127C in
each of the 58 exact RAW/run mappings. If it contains material, its preparation
and applicable sample/unit identity are needed. If it is genuinely unassigned,
that requires explicit source evidence before choosing a physical-sample SDRF
projection. Separately, the template's requirement for concrete biological
replicates on standard rows needs a source-supported representation or an
agreed role-aware validation policy. Arbitrary replicate numbers are not a fix.
No validator rules were weakened in this work.

Remote acceptance evidence:
`/nfs/research/juan/singj/PXD029320_AUTHOR_RECOVERY_20261203_v186/native-role-scope-acceptance.json`.
The exact final validator output remains under
`output-agent/workspaces/PXD029320/external_validation.final.json` in that package.
Both files and the final native table were downloaded to
`work/pxd029320_recovery_20261203/native-v186/`.

All 33 focused adapter tests pass. The unchanged native acceptance binary was
built after 421 Rust library tests passed with one ignored test. These changes
are committed source-recovery and safety improvements with real native
acceptance, but not a passing full accession or a fresh 23-project score.
