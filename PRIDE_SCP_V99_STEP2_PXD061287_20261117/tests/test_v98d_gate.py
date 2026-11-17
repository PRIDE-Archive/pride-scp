#!/usr/bin/env python3
"""v98d: pre_tool gate allows apply_evidence_edits.py only after guard_one_proposal.py PASS; transform drops goals."""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

PKG = Path(__file__).resolve().parent.parent
HOOK = PKG / 'pre_tool_bash_budget.sh'


def gate(cwd, command):
    r = subprocess.run(['sh', str(HOOK)], input=json.dumps({'command': command}), capture_output=True, text=True,
                       timeout=30, env={'PATH': '/usr/bin:/bin', 'JCODE_HOOK_TOOL_NAME': 'bash', 'JCODE_HOOK_CWD': cwd,
                                        'PRIDE_BASH_BUDGET_FILE': f'{cwd}/n', 'PRIDE_BASH_BUDGET': '12'})
    return r.returncode, r.stderr


class EditorGate(unittest.TestCase):
    def test_editor_blocked_without_guard_pass_and_not_counted(self):
        with tempfile.TemporaryDirectory() as w:
            shutil.copy(PKG / 'audit' / 'guard_one_proposal.py', w)
            rc, err = gate(w, 'python apply_evidence_edits.py --help')
            self.assertEqual(rc, 2)
            self.assertIn('Editor blocked', err)
            Path(w, 'proposals.tsv').write_text('row_number\tcolumn_index\n37\t24\n')
            rc, err = gate(w, 'python3 apply_evidence_edits.py --workspace . --proposals proposals.tsv')
            self.assertEqual(rc, 2)
            self.assertIn('BLOCKED', err)
            self.assertFalse(Path(w, 'n').exists())  # blocked editor attempts do not use the bash budget
            self.assertEqual(gate(w, 'ls')[0], 0)
            self.assertEqual(Path(w, 'n').read_text().strip(), '1')

    def test_editor_allowed_when_guard_passes(self):
        with tempfile.TemporaryDirectory() as w:
            Path(w, 'guard_one_proposal.py').write_text("print('V88_ONE_PROPOSAL_PREFLIGHT=PASS')\n")
            self.assertEqual(gate(w, 'python apply_evidence_edits.py --workspace . --proposals proposals.tsv')[0], 0)


class GoalsDropped(unittest.TestCase):
    def test_goals_dropped_priority_filled(self):
        d = {'goals': [{'closed_feedback_loop': 'closed'}],
             'todos': [{'id': 's1', 'content': 'a', 'status': 'pending', 'confidence': 'plausible'}]}
        r = subprocess.run([sys.executable, str(PKG / 'pre_tool_transform.py')], input=json.dumps(d), capture_output=True,
                           text=True, timeout=20, env={**os.environ, 'JCODE_HOOK_TOOL_NAME': 'todo', 'PRIDE_TRANSFORM_LOG': ''})
        out = json.loads(r.stdout)
        self.assertNotIn('goals', out)
        self.assertEqual(out['todos'][0]['priority'], 'high')


if __name__ == '__main__':
    unittest.main()
