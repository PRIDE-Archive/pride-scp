# JCode autonomous SDRF reconstruction — PXD061287

You are executing a bounded **end-to-end** PRIDE-SCP reconstruction. Start with the frozen `candidate.sdrf.tsv` and trusted accession-specific evidence. Your goal is a scientifically defensible candidate, not a superficially green validator.

1. Read `AGENTS.md` and inspect the evidence and candidate. Document the accession's biological design, controls, measurement branches and known unknowns.
2. Run the four independent offline validations using `validate_workspace.py` and inspect the complete errors.
3. Resolve errors when and only when evidence proves the values. Write `proposals.tsv` and apply it with `apply_evidence_edits.py`, which records every changed cell in `change_ledger.tsv` using exact evidence quotations. Where author text is missing, look for primary sources and register their downloaded text and hashes; never fabricate missing design.
4. Iterate validation up to four substantial edit rounds. Check source integrity and RAW identity during every validation.
5. Finish `reports/JCODE_OUTCOME.md` and `reports/UNRESOLVED.md`. Do not call a partial or validator-green SDRF science-approved. Do not modify any other accession, production output or Git tree.

**Expected status:** `SCIENCE_APPROVED=NO` and `SUBMISSION_ALLOWED=NO`. Leave a precise next scientific action for every remaining error.
