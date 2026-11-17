import json, sys, unittest
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import v97_claim_audit as c

def tr(*calls):
    out = []
    for i, (name, args, err) in enumerate(calls):
        out += [{'type': 'tool_start', 'id': str(i), 'name': name}, {'type': 'tool_input', 'delta': json.dumps(args)},
                {'type': 'tool_done', 'id': str(i), 'name': name, 'output': '', 'error': err}]
    return '\n'.join(json.dumps(e) for e in out)

class ClaimAudit(unittest.TestCase):
    def test_listed_not_read_is_flagged_and_bash_count_checked(self):
        t = tr(('ls', {'path': 'evidence'}, None), ('read', {'file_path': 'evidence/projects.json'}, None),
               ('bash', {'command': 'python validate_workspace.py'}, None))
        r = c.audit(t, 'I searched projects.json and ROW_BRANCH_EVIDENCE.tsv. Bash calls: 7', ['projects.json', 'ROW_BRANCH_EVIDENCE.tsv'])
        self.assertEqual(r['named_but_never_opened'], ['ROW_BRANCH_EVIDENCE.tsv'])
        self.assertEqual((r['executed_bash_in_trace'], r['bash_count_mismatch']), (1, [7]))
        self.assertFalse(r['clean'])

    def test_clean_report(self):
        t = tr(('read', {'file_path': 'evidence/projects.json'}, None))
        self.assertTrue(c.audit(t, 'Cited evidence/projects.json.', ['projects.json'])['clean'])
