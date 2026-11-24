# PXD058457 non-guessable evidence fixture

This is an evaluation-only evidence packet, not a production workspace.

- Candidate row: `Sample 150`.
- Masked field: `comment[rehydration volume]`.
- Evidence: the author SDRF row keyed by the same RAW filename states `300nl`.
- The value is not encoded by the source name or RAW filename.
- The fixture intentionally omits the hidden expected-answer file and the frozen production validator.

Use it to test evidence alignment and proposal generation. Build a full guarded workspace only after the generic contract supports projects without `comment[file uri]`.
