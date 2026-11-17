# PRIDE-SCP continuation prompt: step 2 done → step 2b/3 (2026-11-17)

Read `PRIDE_SCP_MASTER_AUTHORITATIVE_HANDOFF_2026-11-16.md`, then the 2026-11-17 entries of `PRIDE_SCP_ROLLING_HANDOFF_V96_APPEND_2026-11-16.md`.

**State.** Step 2, the positive control, is shown on one masked cell of one accession.
- Package: `PRIDE_SCP_V99_STEP2_PXD061287_20261117/` (v99b), deployed on Codon at `/nfs/research/juan/singj/pride-scp/work/jcode_autonomous_v64/`.
- Model: qwen3.6:27b at temperature 0.2 (`PRIDE_MODEL=27b-t02`), on A100.
- Result: the correct cell was edited in 6/8 runs, 5/8 of them also passing the v88 audit (`PASS_ONE_EDIT`), with 0 wrong edits.
- Score with `score_step2.py hidden/expected_answer.json <result workspace> <audit json>`. Check reports with `validation_claim_check.py` (per-template) and `v97_claim_audit.py`.

**How it works.**
- `build_workspace.py` masks one cell of the 66-row author-joined review candidate and writes the answer to `hidden/`. The contained agent cannot see NFS, so it cannot read the answer.
- The guard and audit use per-accession `CONTRACTS` in `audit/guard_one_proposal.py`. `regression_v88_vs_v99.sh` must print `REGRESSION_FAIL=0`, which proves the PXD041388 contract still reproduces the v88 behaviour.
- Run as pst_prd: `ssh codon 'become pst_prd /bin/bash <script>' < /dev/null`, with `/ebi/slurm/codon/bin` on PATH. `submit_v99.sh` honours `V99_N`.

**Next (step 2b, before step 3):**
1. Negative control: the same accession with a masked cell that **no** evidence supports. Expected: abstain, 0 edits, and the guard must block any attempt.
2. A different column (for example biological replicate, if row-level evidence exists) and a second accession, to show it is not tied to one column.
3. Only then step 3: several edits per run. That needs an owner decision to relax the v88 one-edit cap.

Do not change science rules, the frozen source, the 12-bash cap, or the v88 semantics beyond the contract and the editor-backup exemption. SCIENCE_APPROVED=NO, SUBMISSION_ALLOWED=NO.

## Update 13:18Z (v99c, commit 6c1d422)
- Current harness: v99c. The guard now requires the new value to appear in the quote.
- Results:
  - Negative control (32609937-44): 0/8 edits.
  - Positive control (32609948-55): 7/8 correct edits, 6 with audit PASS, 0 wrong.
  - See the handoff entry at 13:17Z.
- Next steps:
  - (a) Owner decision on the lexical residual hole (replicate=1 matches plate_number).
  - (b) Step 2b on another column and accession.
  - (c) Tool-error audit fails now dominate the negative control (5/8). This is the same owner decision as before: should recovered errors fail the audit?
- CORRECTION 13:21Z: the v99c value-in-quote guard rule never fired on GPU. The negative-control 0/8 is model abstention, and the guard protection is proven only by ledger replay. Do not count string-grep hits as guard executions. Parse tool_start/tool_input/tool_done instead.
- 13:28Z state:
  - Live-fire mock proves the v99c rule end-to-end: replaying 32563647 gets BLOCKED and the candidate is unchanged. Mock usage: `MOCK_CONTROL=negative MOCK_PROPOSALS_FILE=...`.
  - The PXD061287 positive answer can be guessed from the ID prefix, so a non-guessable positive control is still needed.
  - PXD058457 author SDRF is a good evidence source but is blocked on owner decisions: the frozen validator needs `comment[file uri]`, and 1100 rows vs 64k context.
  - Owner decisions pending:
    - v99c rule approval
    - lexical hole
    - recovered-error audit policy
    - hidden answers in local git (commit 3b8a5b0, not pushed)
    - PXD058457 design
