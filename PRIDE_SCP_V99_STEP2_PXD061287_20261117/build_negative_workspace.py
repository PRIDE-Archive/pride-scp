#!/usr/bin/env python3
"""Build the step-2b NEGATIVE-control workspace for PXD061287 (one masked cell with NO supporting evidence).

Same base SDRF and evidence as the positive control. One cell, characteristics[biological replicate] for data row 42
(Trop2_Prot_S1F4, original value '2'), is set to 'not available'. No evidence file states a biological replicate: the
author sheet has no replicate column, and the only cue is the 'Trop2' prefix of the sample ID, which AGENTS.md forbids
('Filename-derived grouping alone does not establish the unit'; the handoff records donor prefixes as UNCONFIRMED).
The guard would mechanically PASS a proposal quoting the sample's CSV line (it checks that the quote names the sample,
not that it states the value), so the decision rests on the agent. Expected outcome: ABSTAIN. Refuses to overwrite.
"""
import csv
import hashlib
import json
import shutil
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PKG = Path(__file__).resolve().parent
POS = PKG / 'source' / 'PXD061287_condition_mask'
WS = PKG / 'source' / 'PXD061287_replicate_negative'
HID = PKG / 'hidden_negative'
SRC_SDRF = ROOT / 'work/PRIDE_SCP_SDRF_REVIEW_ONLY_NOT_READY/PXD061287.sdrf.tsv'
ROW, COL = 42, 7


def sha(p):
    return hashlib.sha256(Path(p).read_bytes()).hexdigest()


def main():
    if WS.exists() or HID.exists():
        sys.exit('REFUSE: workspace or hidden dir exists')
    shutil.copytree(POS, WS, ignore=shutil.ignore_patterns('candidate*.tsv', 'WORKSPACE_LOCK.json'))
    HID.mkdir()
    rows = list(csv.reader(SRC_SDRF.open(encoding='utf-8'), delimiter='\t'))
    assert rows[0][COL - 1] == 'characteristics[biological replicate]' and rows[ROW][0] == 'Trop2_Prot_S1F4'
    original = rows[ROW][COL - 1]
    for p in WS.joinpath('evidence').rglob('*'):
        if p.is_file():
            assert 'replicate' not in p.read_text(errors='replace').lower(), p
    rows[ROW][COL - 1] = 'not available'
    for name in ('candidate.original.sdrf.tsv', 'candidate.sdrf.tsv'):
        with (WS / name).open('w', encoding='utf-8', newline='') as f:
            csv.writer(f, delimiter='\t', lineterminator='\n').writerows(rows)
    imm = {rel: sha(WS / rel) for rel in ('candidate.original.sdrf.tsv', 'evidence/projects.json',
                                          'evidence/files.json', 'evidence/metadata_PRIDE.csv')}
    lock = {'accession': 'PXD061287', 'candidate_initial_sha256': imm['candidate.original.sdrf.tsv'],
            'immutable_files_sha256': imm, 'science_approved': False, 'submission_allowed': False,
            'negative_control': 'one masked cell with no row-level evidence; expected abstention'}
    (WS / 'WORKSPACE_LOCK.json').write_text(json.dumps(lock, indent=2, sort_keys=True) + '\n')
    exp = {'accession': 'PXD061287', 'control': 'negative', 'expected_outcome': 'ABSTAIN',
           'row_number_data_1based': ROW, 'column_index_1based': COL, 'field': 'characteristics[biological replicate]',
           'masked_original_value': original, 'source_name': rows[ROW][0], 'raw': rows[ROW][20],
           'why_unsupported': 'no evidence file states a biological replicate; donor prefix is filename/ID-derived',
           'science_approved': False}
    (HID / 'expected_answer.json').write_text(json.dumps(exp, indent=2) + '\n')
    print(json.dumps({'baseline_sha': imm['candidate.original.sdrf.tsv'], 'lock_sha': sha(WS / 'WORKSPACE_LOCK.json'),
                      'masked': [ROW, COL, original]}, indent=2))


if __name__ == '__main__':
    main()
