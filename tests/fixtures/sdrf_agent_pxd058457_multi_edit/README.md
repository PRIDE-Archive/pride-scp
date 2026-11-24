# PXD058457 multi-edit evidence fixture

This is an evaluation-only evidence packet, not a production workspace.

- Candidate row: `Sample 150`.
- Masked fields: `comment[rehydration volume]` and `comment[label]`.
- Evidence: the author SDRF row keyed by the same RAW filename states `300nl` and `NT=label free`.
- Neither value is encoded by the source name or RAW filename.
- The fixture intentionally omits the hidden expected-answer file and the frozen production validator.

Use it to test that one proposal can contain two independently evidenced edits. Build a full guarded workspace only after the generic contract supports projects without `comment[file uri]`.
