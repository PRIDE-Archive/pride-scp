#!/usr/bin/env python3
"""v98c: pre_tool_transform repairs the exact v98b 27b todo/read failure shapes, and never touches science content."""
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HOOK = Path(__file__).resolve().parent.parent / 'pre_tool_transform.py'
TODOS = [{'id': 's1', 'content': 'a', 'status': 'completed', 'priority': 'high', 'confidence': 'verified'},
         {'id': 's5', 'content': 'b', 'status': 'cancelled', 'priority': 'high', 'confidence': 'plausible'}]


def run(tool, d, cwd='.'):
    r = subprocess.run([sys.executable, str(HOOK)], input=json.dumps(d), capture_output=True, text=True, timeout=20,
                       env={**os.environ, 'JCODE_HOOK_TOOL_NAME': tool, 'JCODE_HOOK_CWD': cwd, 'PRIDE_TRANSFORM_LOG': ''})
    return json.loads(r.stdout) if r.stdout.strip() else None


class Transform(unittest.TestCase):
    def test_todos_json_string_and_bad_plan(self):
        out = run('todo', {'plan': '<understands_user_intent>complete', 'todos': json.dumps(TODOS)})
        self.assertNotIn('plan', out)
        self.assertEqual(out['todos'][0]['completion_confidence'], 'verified')
        self.assertNotIn('completion_confidence', out['todos'][1])

    def test_bad_intent_plan_dropped(self):
        out = run('todo', {'plan': {'understands_user_intent': 'Complete JCode V88'}, 'todos': TODOS})
        self.assertNotIn('plan', out)

    def test_plausible_completion_not_upgraded(self):
        t = [dict(TODOS[0], confidence='plausible')]
        self.assertIsNone(run('todo', {'todos': t}))

    def test_valid_input_unchanged(self):
        t = [dict(TODOS[0], completion_confidence='validated')]
        self.assertIsNone(run('todo', {'plan': {'understands_user_intent': 'complete', 'user_intention': 'x'}, 'todos': t}))

    def test_case_only_read_path(self):
        with tempfile.TemporaryDirectory() as w:
            os.makedirs(w + '/validation')
            Path(w + '/validation/LATEST.json').write_text('{}')
            self.assertEqual(run('read', {'file_path': 'validation/latest.json'}, w)['file_path'], 'validation/LATEST.json')
            self.assertIsNone(run('read', {'file_path': 'validation/base_log.log'}, w))

    def test_write_content_never_touched(self):
        self.assertIsNone(run('write', {'file_path': 'reports/V88_SINGLE_EDIT_OUTCOME.md', 'content': 'x'}))

    def test_v98f_batch_trailing_junk_and_superseded(self):
        s = json.dumps([{'tool': 'read', 'file_path': 'a'}]) + ']}'
        self.assertEqual(run('batch', {'tool_calls': s})['tool_calls'], [{'tool': 'read', 'file_path': 'a'}])
        self.assertIsNone(run('batch', {'tool_calls': '[{"a": 1,tool":"x"}]'}))  # unrepairable: left as-is
        out = run('todo', {'todos': [dict(TODOS[1], status='superseded')]})
        self.assertEqual(out['todos'][0]['status'], 'cancelled')


if __name__ == '__main__':
    unittest.main()
