# Publication crosswalk

`tools/build_publication_crosswalk.py` creates two artifacts for an accession:

- `<accession>.publication_crosswalk.tsv`, for exact source-grounded row mappings
- `<accession>.publication_crosswalk.json`, for claims and unresolved linkage

The extractor is deliberately fail-closed. It emits a RAW mapping only when an
exact inventory filename and one explicit `Sample N` or `B########` identifier
occur on the same source line. Study-level claims are retained as evidence, but
are not broadcast into rows by this tool.

The JSON packet can be placed at `annotations/<accession>/` and passed through
the existing `--annotations-dir` input. If the TSV contains rows, it may be
passed separately through `--explicit-row-mapping-manifest` after review.
