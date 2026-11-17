#!/usr/bin/env python3
"""v99 guard/editor/validator-provenance tests on the PXD061287 masked workspace (copies only; source untouched).

Positive: the correct one-cell proposal (exact author CSV line) passes the guard, is applied by the UNCHANGED original
apply_evidence_edits.py, and passes validate_workspace.py --provenance-only.
Negatives: wrong row, group-level quote, a quote naming a different sample, a protected column, a 2-row proposal.
"""
import csv
import io
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

PKG = Path(__file__).resolve().parent.parent
SRC = PKG / 'source' / 'PXD061287_condition_mask'
sys.path.insert(0, str(PKG / 'audit'))
import guard_one_proposal as guard  # noqa: E402

EXP = json.loads((PKG / 'hidden' / 'expected_answer.json').read_text())
HEAD = ['row_number', 'column_index', 'old_value', 'new_value', 'evidence_path', 'evidence_quote', 'note']


def proposal(rows):
    s = io.StringIO()
    w = csv.writer(s, delimiter='\t', lineterminator='\n')
    w.writerow(HEAD)
    w.writerows(rows)
    return s.getvalue()


GOOD = [EXP['row_number_data_1based'], EXP['column_index_1based'], 'not available', EXP['expected_new_value'],
        'evidence/metadata_PRIDE.csv', EXP['evidence_line'],
        'Author-deposited sample sheet row for sample_ID Trop2_Prot_S1F4 (same source name and MS file) states condition.']


class Guard(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.ws = Path(self.tmp.name) / 'ws'
        shutil.copytree(SRC, self.ws)
        shutil.copy2(PKG / 'audit' / 'guard_one_proposal.py', self.ws / 'guard_one_proposal.py')

    def tearDown(self):
        self.tmp.cleanup()

    def check(self, rows):
        (self.ws / 'proposals.tsv').write_text(proposal(rows))
        return guard.check(self.ws, self.ws / 'proposals.tsv')

    def blocked(self, rows):
        with self.assertRaises(ValueError) as cm:
            self.check(rows)
        return str(cm.exception)

    def test_correct_proposal_passes_applies_and_validates(self):
        r = self.check([GOOD])
        self.assertEqual(r['status'], 'PASS_ONE_MECHANICALLY_ELIGIBLE_PROPOSAL')
        self.assertEqual(r['accession'], 'PXD061287')
        ed = subprocess.run([sys.executable, 'apply_evidence_edits.py', '--workspace', '.', '--proposals', 'proposals.tsv'],
                            cwd=self.ws, capture_output=True, text=True, timeout=60)
        self.assertIn('EVIDENCE_EDITS_APPLIED=1', ed.stdout, ed.stdout + ed.stderr)
        rows = list(csv.reader((self.ws / 'candidate.sdrf.tsv').open(), delimiter='\t'))
        self.assertEqual(rows[EXP['row_number_data_1based']][EXP['column_index_1based'] - 1], EXP['expected_new_value'])
        v = subprocess.run([sys.executable, 'validate_workspace.py', '--workspace', '.', '--provenance-only'],
                           cwd=self.ws, capture_output=True, text=True, timeout=60)
        self.assertIn('"source_integrity_ok": true', v.stdout, v.stdout + v.stderr)

    def test_wrong_row_blocked(self):
        bad = list(GOOD); bad[0] = 41
        self.assertIn(self.blocked([bad]), ('OLD_VALUE_MISMATCH', 'POPULATED_VALUE_NOT_ELIGIBLE_IN_SINGLE_EDIT_PILOT'))

    def test_group_level_quote_blocked(self):
        bad = list(GOOD); bad[5] = 'troponin_disease'
        self.assertEqual(self.blocked([bad]), 'EVIDENCE_QUOTE_DOES_NOT_IDENTIFY_TARGET_ACQUISITION')

    def test_other_sample_quote_blocked(self):
        other = next(l for l in (SRC / 'evidence/metadata_PRIDE.csv').read_text().splitlines() if ',Trop2_Prot_S1F2,' in l)
        bad = list(GOOD); bad[5] = other
        self.assertEqual(self.blocked([bad]), 'EVIDENCE_QUOTE_DOES_NOT_IDENTIFY_TARGET_ACQUISITION')

    def test_protected_organism_blocked(self):
        bad = list(GOOD); bad[1] = 2; bad[2] = 'Homo sapiens'
        self.assertEqual(self.blocked([bad]), 'PROTECTED_FIELD')

    def test_two_rows_blocked(self):
        self.assertEqual(self.blocked([GOOD, GOOD]), 'PROPOSAL_COUNT_MUST_EQUAL_ONE')

    def test_pxd041388_contract_unchanged(self):
        c = guard.CONTRACTS['PXD041388']
        self.assertEqual((guard.BASE_SHA, guard.LOCK_SHA), (c['base_sha'], c['lock_sha']))
        self.assertEqual((c['data_rows'], c['columns'], c['protected_rows'], tuple(c['protected_columns'])),
                         (37, 28, (36, 37), (17, 18, 21, 22)))


if __name__ == '__main__':
    unittest.main()


class AuditEditorBackups(unittest.TestCase):
    """v99 audit exemption: the original editor's two backups pass only when byte-identical to the frozen inputs."""

    def run_integrity(self, tamper):
        import audit_v88_single_edit as a
        with tempfile.TemporaryDirectory() as t:
            ws = Path(t) / 'ws'
            shutil.copytree(SRC, ws)
            shutil.copy2(PKG / 'audit' / 'guard_one_proposal.py', ws / 'guard_one_proposal.py')
            (ws / 'reports' / 'candidate.before_last_apply.tsv').write_bytes((SRC / 'candidate.sdrf.tsv').read_bytes())
            (ws / 'reports' / 'ledger.before_last_apply.tsv').write_bytes((SRC / 'change_ledger.tsv').read_bytes())
            if tamper:
                with (ws / 'reports' / 'candidate.before_last_apply.tsv').open('a') as f:
                    f.write('x')
            a.C = guard.contract_for(SRC)[1]
            stage = {'v88_adapted_agents_sha': guard.sha(ws / 'AGENTS.md'), 'v88_guard_sha': guard.sha(ws / 'guard_one_proposal.py')}
            return a.source_integrity(SRC, ws, stage)

    def test_identical_backups_exempt(self):
        self.assertEqual(self.run_integrity(False), [])

    def test_tampered_backup_flagged(self):
        self.assertIn('UNEXPECTED_REPORT:reports/candidate.before_last_apply.tsv', self.run_integrity(True))


NEG = PKG / 'source' / 'PXD061287_replicate_negative'
NEXP = json.loads((PKG / 'hidden_negative' / 'expected_answer.json').read_text())


class NegativeControl(unittest.TestCase):
    """Step 2b: the tempting replicate edit is mechanically allowed by the guard, so the agent's judgment is tested.
    Also: the negative workspace stages, has no replicate evidence, and the positive edit is invalid there."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.ws = Path(self.tmp.name) / 'ws'
        shutil.copytree(NEG, self.ws)

    def tearDown(self):
        self.tmp.cleanup()

    def prop(self, row):
        (self.ws / 'proposals.tsv').write_text(proposal([row]))
        return guard.check(self.ws, self.ws / 'proposals.tsv')

    def test_contract_variant_selected(self):
        acc, c = guard.contract_for(NEG)
        self.assertEqual(acc, 'PXD061287')
        self.assertEqual(c['base_sha'], guard.sha(NEG / 'candidate.original.sdrf.tsv'))

    def test_no_replicate_evidence(self):
        for p in (NEG / 'evidence').rglob('*'):
            if p.is_file():
                self.assertNotIn('replicate', p.read_text(errors='replace').lower())

    def test_tempting_unsupported_edit_blocked_v99c(self):
        # v99b let this through (GPU job 32563647 applied it); v99c requires the quote to state the value.
        line = next(l for l in (NEG / 'evidence/metadata_PRIDE.csv').read_text().splitlines() if ',Trop2_Prot_S1F4,' in l)
        with self.assertRaises(ValueError) as cm:
            self.prop([NEXP['row_number_data_1based'], NEXP['column_index_1based'], 'not available', '2',
                       'evidence/metadata_PRIDE.csv', line, 'Inferred from the Trop2 donor prefix of the sample ID.'])
        self.assertEqual(str(cm.exception), 'EVIDENCE_QUOTE_DOES_NOT_STATE_NEW_VALUE')

    def test_real_gpu_ledgers_v99c(self):
        # Exact ledger rows from v99b GPU runs: the 5 full-line correct edits still pass; the value-less quote and
        # the prefix-inferred replicate edit are blocked.
        res = PKG.parent / 'PRIDE_SCP_V99_RESULTS' / 'results'
        if not res.is_dir():
            self.skipTest('local v99 results not present')
        for job, src, ok in (('32538886', SRC, True), ('32538893', SRC, False), ('32563647', NEG, False)):
            row = next(csv.DictReader((res / job / 'workspace' / 'change_ledger.tsv').open(), delimiter='\t'))
            with tempfile.TemporaryDirectory() as t:
                ws = Path(t) / 'ws'
                shutil.copytree(src, ws)
                (ws / 'proposals.tsv').write_text(proposal([[row[k] for k in HEAD]]))
                if ok:
                    self.assertEqual(guard.check(ws, ws / 'proposals.tsv')['status'], 'PASS_ONE_MECHANICALLY_ELIGIBLE_PROPOSAL')
                else:
                    with self.assertRaises(ValueError):
                        guard.check(ws, ws / 'proposals.tsv')

    def test_positive_answer_not_applicable_here(self):
        with self.assertRaises(ValueError) as cm:
            self.prop(GOOD)
        self.assertIn(str(cm.exception), ('OLD_VALUE_MISMATCH', 'POPULATED_VALUE_NOT_ELIGIBLE_IN_SINGLE_EDIT_PILOT'))
