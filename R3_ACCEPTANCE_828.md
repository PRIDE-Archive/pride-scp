# R3.4 Acceptance — 828/1000 (uniform raw-header acquisition fallback)

Prev: r3/integration4 = 824/1000 (HEAD e4526e3). This iteration: **828/1000, net +4, ZERO regressions.**

## What changed
Branch `r3/acq-uniform` (= `r3/integration5`), commit `8c307d6` "Add gated uniform raw-header
acquisition fallback" (worker tulip, gpt-5.6-luna). One function `apply_uniform_rawheader_acquisition`
in `crates/pride-scp-sdrf/src/lib.rs`, reachable from `rerun_sdrf_late_passes`. +98/-1 lines, 1 test.

Plus staged-data recovery `r2_stage6_rawhdr` (strict superset of r2_stage5; worker daisy): re-fetched
full filename-group raw headers for the 19 range-readable instrument/acquisition fails. The staged
recovery alone was net 0 (see below); the +4 comes from pairing it with the acquisition fallback.

## Mechanism
The late pass already assigns project-wide instrument uniformly (`apply_late_project_vendor_instruments`).
The new fallback is the acquisition analog, strictly gated:
- fires only when the project's raw-header acquisition claims (`source` contains "rawheader") are
  exactly ONE distinct value AND no acquisition claim anywhere disagrees (no DDA+DIA mix);
- fills ONLY `not available` cells in `comment[proteomics data acquisition method]`, never overwrites;
- fail-closed otherwise. No fabrication: the value is the uniform header-observed acquisition, and
  the project-wide broadcast is the established pattern already used for instrument.

## Validation (authoritative, Codon)
- Lane `r3_acqunif_v1`, full-1000, binary built from `8c307d6`, evidence root `r2_stage6_rawhdr`.
- `r2_score.py`: PASS=828 (vs ee6c 766 baseline: new=73, "regressions"=11).
- DIRECT compare vs the integration4 (824) PASS set: **NEW = PXD010415 PXD041108 PXD057951 PXD075810
  (+4); REGRESSED = none.**
- The 11 "regressions vs 766" are a pre-existing validator-flap set: every one is ALSO FAIL in
  integration4 (verified), so they are not caused by this change.
- `cargo test -p pride-scp-sdrf`: 663 passed (+1 new gate test), 0 failed.

## Honest scope / what stays fail-closed (correct, not a gap)
- Raw-header staged recovery applied correctly (e.g. PXD075810: all 380 instrument rows filled) but
  by itself flipped 0 projects, because residual `not available` cells were on genuinely
  unrecoverable rows: Sciex `.wiff` mixed with Thermo `.raw` (PXD002537), `.7z`/`.zip` archive-locked
  rows (PXD059245 instrument), or `.mzml`-only files.
- Still fail-closed after this iteration (evidence genuinely mixed/absent): instrument fails with
  mixed vendors or archive rows (PXD002537, PXD004426, PXD014421, PXD038114, PXD011510, PXD045012,
  PXD059245, PXD048861); mixed DDA+DIA acquisition (PXD041068, PXD037656, PXD061729); no-acquisition-
  evidence (PXD011919). These are correct fail-closed outcomes, not bugs.

## Ceiling
828/1000 is the evidence-backed ceiling for the staged data + range-readable raw headers. Going
higher would need either extracting `.zip`/`.rar`-sealed raw or parsing `.mzml` headers (separate
lane), or per-row sample/channel tables for label/organism/replicate — none available without
fabrication.
