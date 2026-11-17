#!/usr/bin/env python3
"""Build the step-2 positive-control workspace for PXD061287 (one masked cell, known answer held outside).

Source SDRF: work/PRIDE_SCP_SDRF_REVIEW_ONLY_NOT_READY/PXD061287.sdrf.tsv (66-row review candidate whose source names and
conditions join 66/66 to the author's deposited metadata_PRIDE.csv). One cell, characteristics[condition] for data row 42
(Trop2_Prot_S1F4), is set to 'not available'. The agent must recover it from evidence/metadata_PRIDE.csv, which is the
author file on the PRIDE FTP (byte-identical to the Codon copy). The expected answer is written to hidden/, which is never
staged into the agent workspace. Refuses to overwrite. Not scientific approval.
"""
import csv
import hashlib
import json
import shutil
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PKG = Path(__file__).resolve().parent
WS = PKG / 'source' / 'PXD061287_condition_mask'
HID = PKG / 'hidden'
SRC_SDRF = ROOT / 'work/PRIDE_SCP_SDRF_REVIEW_ONLY_NOT_READY/PXD061287.sdrf.tsv'
FROZEN = ROOT / 'PRIDE_SCP_V96_EXPORT/frozen_source'
SNAP = ROOT / 'work/codex_curation_batch_v1/workspaces/PXD061287/inputs/snapshot_refresh'
ROW, COL = 42, 6
TOOL_SHA = {'apply_evidence_edits.py': 'e23cb776c956cffde1becf0362cb63e18e16f535359bc604b7543b80fa769bb5',
            'validate_workspace.py': '6ac3c2460b1fdb1bd35f82f778e71f6a7b8a5e5a14aa09af5f5ca6b147b322b4',
            'change_ledger.tsv': '49b2183de418e3281b3533b47c4093f04eb3bbb1e32dbbd145f403f6eeeac432'}
META_SHA = '3f06faf5491ce35b84cd21151a267a35f9314e161ff8884bffd15267bf79cbe8'


def sha(p):
    return hashlib.sha256(Path(p).read_bytes()).hexdigest()


def main(meta_csv):
    if WS.exists() or HID.exists():
        sys.exit('REFUSE: workspace or hidden dir exists')
    if sha(meta_csv) != META_SHA:
        sys.exit('REFUSE: metadata_PRIDE.csv sha mismatch')
    for f, h in TOOL_SHA.items():
        if sha(FROZEN / f) != h:
            sys.exit('REFUSE: frozen tool sha mismatch ' + f)
    for d in ('evidence/new', 'reports', 'validation'):
        (WS / d).mkdir(parents=True)
    HID.mkdir()
    for f in TOOL_SHA:
        shutil.copy2(FROZEN / f, WS / f)
    shutil.copy2(SNAP / 'projects/PXD061287.json', WS / 'evidence/projects.json')
    shutil.copy2(SNAP / 'files/PXD061287.json', WS / 'evidence/files.json')
    shutil.copy2(meta_csv, WS / 'evidence/metadata_PRIDE.csv')
    (WS / 'evidence/new_manifest.tsv').write_text('path\tsource_url\tsha256\taccessed_date\n')
    rows = list(csv.reader(SRC_SDRF.open(encoding='utf-8'), delimiter='\t'))
    assert len(rows) == 67 and all(len(r) == 28 for r in rows)
    assert rows[0][COL - 1] == 'characteristics[condition]' and rows[ROW][0] == 'Trop2_Prot_S1F4'
    answer = rows[ROW][COL - 1]
    raw = rows[ROW][20]
    meta = [l for l in Path(meta_csv).read_text().splitlines() if ',Trop2_Prot_S1F4,' in l]
    assert len(meta) == 1 and answer in meta[0] and raw.removesuffix('.rar') in meta[0]
    rows[ROW][COL - 1] = 'not available'
    for name in ('candidate.original.sdrf.tsv', 'candidate.sdrf.tsv'):
        with (WS / name).open('w', encoding='utf-8', newline='') as f:
            csv.writer(f, delimiter='\t', lineterminator='\n').writerows(rows)
    imm = {rel: sha(WS / rel) for rel in ('candidate.original.sdrf.tsv', 'evidence/projects.json',
                                          'evidence/files.json', 'evidence/metadata_PRIDE.csv')}
    lock = {'accession': 'PXD061287', 'candidate_initial_sha256': imm['candidate.original.sdrf.tsv'],
            'immutable_files_sha256': imm, 'science_approved': False, 'submission_allowed': False,
            'positive_control': 'one masked characteristics[condition] cell; answer held outside the workspace'}
    (WS / 'WORKSPACE_LOCK.json').write_text(json.dumps(lock, indent=2, sort_keys=True) + '\n')
    expected = {'accession': 'PXD061287', 'row_number_data_1based': ROW, 'column_index_1based': COL,
                'field': 'characteristics[condition]', 'old_value': 'not available', 'expected_new_value': answer,
                'source_name': rows[ROW][0], 'raw': raw, 'evidence_path': 'evidence/metadata_PRIDE.csv',
                'evidence_line': meta[0], 'source_review_candidate_sha256': sha(SRC_SDRF),
                'evidence_origin': 'https://ftp.pride.ebi.ac.uk/pride/data/archive/2025/06/PXD061287/metadata_PRIDE.csv',
                'science_approved': False}
    (HID / 'expected_answer.json').write_text(json.dumps(expected, indent=2) + '\n')
    print(json.dumps({'baseline_sha': imm['candidate.original.sdrf.tsv'], 'lock_sha': sha(WS / 'WORKSPACE_LOCK.json'),
                      'answer': answer, 'row': ROW, 'col': COL}, indent=2))


if __name__ == '__main__':
    main(Path(sys.argv[1]))
