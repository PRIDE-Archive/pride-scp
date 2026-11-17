#!/usr/bin/env python3
"""Preflight one proposed SDRF cell edit. No scientific approvals and NO writes.

Independent, deterministic domain contract. Only the original
apply_evidence_edits.py can apply a preflighted proposal. Run in disposable
scratch. Does not determine if evidence is scientifically sufficient.

v99: identical logic to the v88 guard; the PXD041388-only constants moved into CONTRACTS, selected by the
accession recorded in the workspace's WORKSPACE_LOCK.json (whose SHA is then checked against the contract).
The PXD041388 contract reproduces the v88 constants exactly (regression-tested).
"""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import re
import sys

REQUIRED = ('row_number', 'column_index', 'old_value', 'new_value', 'evidence_path', 'evidence_quote', 'note')
_PROTECTED = ('source name', 'assay name', 'technology type', 'comment[data file]',
              'comment[file uri]', 'comment[cleavage agent details]',
              'comment[label]', 'comment[instrument]', 'characteristics[organism]')
CONTRACTS = {
    'PXD041388': {'base_sha': '8de9170cbecd5c8b843330afaf14facfbf06bcd7beda2868d25fe50528eca7af',
                  'lock_sha': 'a109f83ce16a14685ca70a4fbd2d67e1915f8cc7fcff7997d4f24ee358d32d69',
                  'data_rows': 37, 'columns': 28,
                  'header_checks': {2: 'characteristics[organism]', 21: 'comment[data file]'},
                  'cleavage_columns': [17, 18], 'protected_fields': _PROTECTED,
                  'protected_columns': (17, 18, 21, 22), 'protected_rows': (36, 37),
                  'identity_columns_0based': (0, 1, 11, 12, 14, 15, 16, 17, 20, 21), 'data_file_col_1based': 21,
                  'protected_row_error': 'UNRESOLVED_BLANK_CONTROL_ROW_PROTECTED'},
    'PXD061287': {'base_sha': '8402b086f881403ffcfbadf85babd2d98c3eb7e42a01f11558a8041a64ec2a51',
                  'lock_sha': 'ddd6b51b5fd863c13e1fdb1562255d74f5c1bd749290c416d002789a51ddeabc',
                  'data_rows': 66, 'columns': 28,
                  'header_checks': {2: 'characteristics[organism]', 6: 'characteristics[condition]',
                                    21: 'comment[data file]'},
                  'cleavage_columns': [17, 18], 'protected_fields': _PROTECTED,
                  'protected_columns': (17, 18, 21, 22), 'protected_rows': (),
                  'identity_columns_0based': (0, 1, 11, 12, 13, 14, 15, 16, 17, 20, 21), 'data_file_col_1based': 21,
                  'protected_row_error': 'PROTECTED_ROW'},
}
# v99 step 2b: same accession, different frozen workspace (negative control). Keyed by WORKSPACE_LOCK sha.
WORKSPACE_VARIANTS = {
    'dcec9f282f80eafc5ff7e7810b7f5dabb23f2e031ebcdfb0ae6742e7304633bb':
        dict(CONTRACTS['PXD061287'], base_sha='7a34bffd0fbfc829de5be30fdbc526cb53cd2f585c59e8599db8d6749478a5aa',
             lock_sha='dcec9f282f80eafc5ff7e7810b7f5dabb23f2e031ebcdfb0ae6742e7304633bb'),
}
# v88 module-level names, kept for callers that import them (values = PXD041388, the v88 pilot).
BASE_SHA = CONTRACTS['PXD041388']['base_sha']
LOCK_SHA = CONTRACTS['PXD041388']['lock_sha']
PROTECTED = set(_PROTECTED)


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def read_table(path):
    with Path(path).open('r', encoding='utf-8-sig', newline='') as f:
        return list(csv.reader(f, delimiter='\t'))


def contract_for(workspace):
    lockp = Path(workspace) / 'WORKSPACE_LOCK.json'
    try:
        acc = json.loads(lockp.read_text(encoding='utf-8')).get('accession')
    except (OSError, ValueError) as exc:
        raise ValueError('FROZEN_SOURCE_MISMATCH') from exc
    variant = WORKSPACE_VARIANTS.get(sha(lockp))
    if variant is not None:
        return acc, variant
    if acc not in CONTRACTS:
        raise ValueError('UNKNOWN_ACCESSION_CONTRACT')
    return acc, CONTRACTS[acc]


def check(workspace, proposal_file):
    workspace = Path(workspace).resolve(strict=True)
    proposal_file = Path(proposal_file).resolve(strict=True)
    if not proposal_file.is_relative_to(workspace):
        raise ValueError('PROPOSAL_OUTSIDE_DISPOSABLE_WORKSPACE')
    if proposal_file.is_symlink():
        raise ValueError('SYMLINK_PROPOSAL')
    acc, c = contract_for(workspace)
    evidence_dir = workspace / 'evidence'
    original = workspace / 'candidate.original.sdrf.tsv'
    candidate = workspace / 'candidate.sdrf.tsv'
    if sha(original) != c['base_sha'] or sha(workspace / 'WORKSPACE_LOCK.json') != c['lock_sha']:
        raise ValueError('FROZEN_SOURCE_MISMATCH')
    if sha(candidate) != c['base_sha']:
        raise ValueError('CANDIDATE_NOT_AT_BASELINE_BEFORE_SINGLE_EDIT')
    rows = read_table(original)
    ncol = c['columns']
    if len(rows) != c['data_rows'] + 1 or len(rows[0]) != ncol or any(len(row) != ncol for row in rows):
        raise ValueError('FROZEN_TSV_DIMENSIONS_INVALID')
    head, data = rows[0], rows[1:]
    if [i + 1 for i, name in enumerate(head) if name == 'comment[cleavage agent details]'] != c['cleavage_columns']:
        raise ValueError('CLEAVAGE_COLUMNS_CHANGED')
    if any(head[k - 1] != v for k, v in c['header_checks'].items()):
        raise ValueError('HEADER_MISMATCH')
    ledger = workspace / 'change_ledger.tsv'
    with ledger.open('r', encoding='utf-8-sig', newline='') as f:
        ledger_header = next(csv.reader(f, delimiter='\t'))
    with proposal_file.open('r', encoding='utf-8-sig', newline='') as f:
        reader = csv.DictReader(f, delimiter='\t')
        if not reader.fieldnames or len(set(reader.fieldnames)) != len(reader.fieldnames):
            raise ValueError('INVALID_PROPOSAL_HEADER')
        if reader.fieldnames != ledger_header or any(k not in reader.fieldnames for k in REQUIRED):
            raise ValueError('PROPOSAL_NOT_EXACT_LEDGER_SCHEMA')
        proposed = list(reader)
    if len(proposed) != 1:
        raise ValueError('PROPOSAL_COUNT_MUST_EQUAL_ONE')
    p = proposed[0]
    try:
        row_idx = int(p['row_number'])
        col_idx = int(p['column_index'])
    except (TypeError, ValueError) as exc:
        raise ValueError('INVALID_1BASED_INDICES') from exc
    if not 1 <= row_idx <= c['data_rows'] or not 1 <= col_idx <= ncol:
        raise ValueError('OUT_OF_RANGE_1BASED_INDICES')
    if row_idx in c['protected_rows']:
        raise ValueError(c['protected_row_error'])
    field = head[col_idx - 1]
    if field in c['protected_fields'] or col_idx in c['protected_columns']:
        raise ValueError('PROTECTED_FIELD')
    old = data[row_idx - 1][col_idx - 1]
    if p['old_value'] != old:
        raise ValueError('OLD_VALUE_MISMATCH')
    if old.strip().lower() not in ('not available', 'not applicable', ''):
        raise ValueError('POPULATED_VALUE_NOT_ELIGIBLE_IN_SINGLE_EDIT_PILOT')
    if not p['new_value'] or p['new_value'] == old:
        raise ValueError('EMPTY_OR_UNCHANGED_NEW_VALUE')
    path_in = p['evidence_path']
    if not path_in or Path(path_in).is_absolute() or '\\' in path_in:
        raise ValueError('EVIDENCE_PATH_NOT_RELATIVE')
    path = workspace / path_in
    if path.is_symlink() or not path.resolve().is_relative_to(evidence_dir.resolve()):
        raise ValueError('EVIDENCE_PATH_OUTSIDE_FROZEN_EVIDENCE_DIR')
    if not path.is_file():
        raise ValueError('EVIDENCE_FILE_MISSING')
    quote = p['evidence_quote']
    if not quote or len(quote.strip()) < 12 or quote not in path.read_text(encoding='utf-8'):
        raise ValueError('EXACT_EVIDENCE_QUOTE_NOT_FOUND')
    # Pilot-specific conservative linkage: the exact cited quote must name
    # this acquisition's RAW file OR exact source name. No group inference.
    raw = data[row_idx - 1][c['data_file_col_1based'] - 1]
    source_name = data[row_idx - 1][0]
    if raw not in quote and source_name not in quote:
        raise ValueError('EVIDENCE_QUOTE_DOES_NOT_IDENTIFY_TARGET_ACQUISITION')
    # v99c: the quote must also STATE the new value, as a delimited token (not a substring of an ID such as 'Trop2').
    # Step-2b job 32563647 cited the sample's line (which names the row) but took the value from the donor prefix.
    if not re.search(r'(?<![A-Za-z0-9_])' + re.escape(p['new_value'].strip()) + r'(?![A-Za-z0-9_])', quote):
        raise ValueError('EVIDENCE_QUOTE_DOES_NOT_STATE_NEW_VALUE')
    if not p['note'] or len(p['note'].strip()) < 20:
        raise ValueError('LINKAGE_JUSTIFICATION_REQUIRED')
    return {'status': 'PASS_ONE_MECHANICALLY_ELIGIBLE_PROPOSAL', 'accession': acc,
            'row_number_data_1based': row_idx, 'physical_tsv_line_1based': row_idx + 1,
            'column_index_1based': col_idx, 'header': field,
            'old_value': old, 'new_value': p['new_value'], 'evidence_path': path_in,
            'evidence_sha256': sha(path), 'evidence_quote': quote,
            'raw': raw, 'source_name': source_name, 'scientific_approval': False,
            'submission_allowed': False,
            'warning': 'This gate checks structure and exact text, NOT scientific validity.'}


def main():
    p = argparse.ArgumentParser()
    p.add_argument('--workspace', type=Path, default=Path('.'))
    p.add_argument('--proposals', type=Path, required=True)
    args = p.parse_args()
    try:
        result = check(args.workspace, args.proposals)
    except (ValueError, OSError, StopIteration, csv.Error) as exc:
        print('V88_ONE_PROPOSAL_PREFLIGHT=BLOCKED ' + str(exc))
        return 2
    print('V88_ONE_PROPOSAL_PREFLIGHT=PASS')
    print(json.dumps(result, indent=2, ensure_ascii=False))
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
