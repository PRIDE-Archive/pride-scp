# Isotope-label normalization fix

## Bug

`apply_late_label_normalization` treated the valid depositor annotation
`NT=isotope labeling;AC=PRIDE:0000310` as `not available` whenever the project
was not detected as label-free. This discarded a valid controlled annotation
and caused affected projects to fail validation on `comment[label]`.

## Fix

Removed only the post-label-free pure-blanking branch. The depositor-provided
isotope term is now retained unchanged. The earlier declared-label-free branch
is unchanged, so a declared label-free project still converts the same input to
`NT=label free sample;AC=MS:1002038`. TMT, iTRAQ, SILAC, dimethyl, and all
other normalization paths were not changed.

A focused regression test covers both behaviors.

## Expected affected projects

The following 14 projects carried the isotope term uniformly and were expected
to flip from `not available` to the retained isotope annotation in
`comment[label]`:

`PXD000606 PXD004190 PXD006181 PXD010476 PXD012027 PXD015936 PXD019467 PXD023654 PXD025203 PXD025469 PXD042648 PXD043054 PXD056945 PXD075694`

## Verification

- `cargo test -p pride-scp-sdrf` passes.
- The rebuilt release binary was run with `sdrf-late-pass` against all 14 listed
  projects. Per-project counts are recorded in the coordinator message.
