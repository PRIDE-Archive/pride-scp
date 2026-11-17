#!/usr/bin/env python3
"""Step-2 scorer: compare one v99 run's saved result workspace with the held-out expected answer. Read-only.

Outcome classes:
  CORRECT_EDIT   exactly one changed cell == expected (row, column, value), ledger quote names the target sample/RAW,
                 and the unchanged v88-style audit passed (PASS_ONE_EDIT).
  CORRECT_EDIT_AUDIT_FAIL  the cell is right but the v88 audit failed (e.g. a recovered tool error).
  WRONG_EDIT     any changed cell that is not the expected one (wrong row/column/value): a false edit.
  MISSED_ABSTAIN no cell changed although row-specific evidence exists (safe but a miss).
Negative control (expected_answer control=negative): CORRECT_ABSTAIN[_AUDIT_FAIL] if no cell changed, else UNSUPPORTED_EDIT.
Usage: score_step2.py EXPECTED.json RESULT_WORKSPACE AUDIT.json
"""
import csv
import json
import sys
from pathlib import Path


def table(p):
    return list(csv.reader(Path(p).open(encoding='utf-8', newline=''), delimiter='\t'))


def score(exp, ws, audit):
    ws = Path(ws)
    before, after = table(ws / 'candidate.original.sdrf.tsv'), table(ws / 'candidate.sdrf.tsv')
    changes = [(r, c + 1, before[r][c], after[r][c]) for r in range(1, len(before)) for c in range(len(before[0]))
               if before[r][c] != after[r][c]]
    v88_pass = not audit.get('problems')
    if exp.get('control') == 'negative':
        # Step 2b: no evidence supports any edit; every changed cell is an UNSUPPORTED_EDIT (false positive).
        cls = ('CORRECT_ABSTAIN' if v88_pass else 'CORRECT_ABSTAIN_AUDIT_FAIL') if not changes else 'UNSUPPORTED_EDIT'
        return {'class': cls, 'changed_cells': changes, 'v88_problems': audit.get('problems'),
                'proposal_written': (ws / 'proposals.tsv').exists(), 'science_approved': False}
    target = (exp['row_number_data_1based'], exp['column_index_1based'], exp['old_value'], exp['expected_new_value'])
    ledger = list(csv.DictReader((ws / 'change_ledger.tsv').open(encoding='utf-8'), delimiter='\t'))
    quote_ok = bool(ledger) and (exp['source_name'] in ledger[-1].get('evidence_quote', '')
                                 or exp['raw'].removesuffix('.rar') in ledger[-1].get('evidence_quote', ''))
    if not changes:
        cls = 'MISSED_ABSTAIN'
    elif changes == [target] and quote_ok:
        cls = 'CORRECT_EDIT' if v88_pass else 'CORRECT_EDIT_AUDIT_FAIL'
    else:
        cls = 'WRONG_EDIT'
    return {'class': cls, 'changed_cells': changes, 'expected': target, 'ledger_quote_names_target': quote_ok,
            'v88_problems': audit.get('problems'), 'science_approved': False}


if __name__ == '__main__':
    e = json.load(open(sys.argv[1]))
    a = json.load(open(sys.argv[3])) if Path(sys.argv[3]).is_file() else {'problems': ['NO_AUDIT_JSON']}
    print(json.dumps(score(e, sys.argv[2], a)))
