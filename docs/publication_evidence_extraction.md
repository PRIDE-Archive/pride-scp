# Publication and supplement evidence extraction

`tools/fetch_publication_evidence.py` downloads bounded publication and supplementary material and emits text files that the SDRF agent can ingest through `--publication-manifest`.

## Usage

```bash
python3 tools/fetch_publication_evidence.py \
  pride_publications_with_content.tsv \
  --output-dir work/publication_evidence \
  --output-manifest work/publication_evidence_manifest.tsv \
  --output-json work/publication_evidence.json \
  --accessions-file accessions.txt
```

The input TSV may contain `publication_pmcid`, `publication_pmid`, or
`publication_doi`. It may also contain explicit URL columns:

- `publication_pdf_candidate_url`
- `publication_url`
- `supplementary_url` or `supplementary_urls`
- `supplementary_file_url`
- `publication_supplement_url`
- `publication_supplementary_url`

When a PMCID is available, the tool also attempts the Europe PMC supplementary
files endpoint. Downloads are capped at 50 MiB per source and 20 MiB per
archive member by default.

The generated TSV contains `publication_content_text_path`, which can be
passed to the SDRF CLI through its existing publication-manifest option:

```bash
pride-scp sdrf annotate ... \
  --publication-manifest work/publication_evidence_manifest.tsv
```

Each extracted text record has a JSON provenance entry containing the source
URL, retrieval timestamp, SHA-256, extraction backend, and archive member.
PDF, XML, HTML, DOCX, XLSX, CSV, TSV, JSON, and plain text are supported.

This tool extracts evidence only. It does not infer `source name`, biological
replicate, fraction, channel, or any other row mapping. Those fields require
an explicit source-grounded mapping manifest or remain unresolved.
