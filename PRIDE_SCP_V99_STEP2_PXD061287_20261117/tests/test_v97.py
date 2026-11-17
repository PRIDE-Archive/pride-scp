#!/usr/bin/env python3
"""Self-checks for v96 diagnosis tools. Synthetic traces only; no Codon data, no model.

Run: python3 test_v96.py   (optional live hook check: PINNED_JCODE=/path/to/jcode-v0.99.0)
"""
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

import sys
sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import v96_v88_diagnose as d

HERE = Path(__file__).resolve().parent
HOOK = HERE.parent / 'pre_tool_bash_budget.sh'


def ev(*events):
    return '\n'.join(json.dumps(e) for e in events) + '\n'


def tool(i, name, args, output='ok', error=None):
    return [{'type': 'tool_start', 'id': i, 'name': name},
            {'type': 'tool_input', 'delta': json.dumps(args)},
            {'type': 'tool_exec', 'id': i, 'name': name},
            {'type': 'tool_done', 'id': i, 'name': name, 'output': output, 'error': error}]


class Trace(unittest.TestCase):
    def test_real_v88_trace_facts_when_available(self):
        p = HERE.parent / 'fixtures' / 'jcode-events-18058369.ndjson'
        if not p.is_file():
            self.skipTest('private v88 trace not staged')
        r = d.analyze_trace(p.read_text())
        self.assertEqual((r['shell_calls_top_level_bash'], r['todo_tool_calls'], len(r['compactions'])), (26, 0, 1))

    def test_counts_batch_shell_and_classifies_stop(self):
        t = ev({'type': 'start', 'session_id': 's', 'provider': 'p', 'model': 'm'},
               *tool('a', 'bash', {'command': 'python validate_workspace.py --workspace . --validator x'}),
               *tool('b', 'batch', {'tool_calls': [{'tool': 'bash', 'command': 'cat AGENTS.md'},
                                                   {'tool': 'read', 'file_path': 'x'}]}),
               {'type': 'message_end', 'stop_reason': 'tool_use'},
               {'type': 'compaction', 'trigger': 'auto', 'pre_tokens': 60000, 'post_tokens': 9000},
               {'type': 'text_delta', 'text': 'I abstain.'},
               {'type': 'message_end', 'stop_reason': 'stop'},
               {'type': 'done', 'provider': 'p', 'model': 'm', 'text': 'I abstain.'})
        r = d.analyze_trace(t)
        self.assertEqual(r['shell_calls_top_level_bash'], 1)
        self.assertEqual(r['shell_calls_inside_batch'], 1)
        self.assertEqual(r['shell_kinds'], {'validator': 1, 'read_only_inspection': 1})
        self.assertEqual(len(r['compactions']), 1)
        self.assertEqual(r['report_write_attempts'], [])
        self.assertTrue(r['stop_classification'].startswith('MODEL_ENDED_TURN_WITHOUT_TOOL_CALL'))

    def test_no_done_event_is_reported(self):
        r = d.analyze_trace(ev({'type': 'start'}, *tool('a', 'bash', {'command': 'ls'})))
        self.assertTrue(r['stop_classification'].startswith('NO_DONE_EVENT'))

    def test_hook_block_is_counted(self):
        r = d.analyze_trace(ev(*tool('a', 'bash', {'command': 'ls'}, error='Tool call blocked by pre_tool hook: x'),
                               {'type': 'done'}))
        self.assertEqual(r['shell_calls_blocked_by_hook'], 1)


class Completion(unittest.TestCase):
    def check(self, text):
        with tempfile.TemporaryDirectory() as w:
            if text is not None:
                (Path(w) / 'reports').mkdir()
                (Path(w) / d.REPORT).write_text(text)
            return d.completion_status(w)

    def test_absent(self):
        self.assertIn('REPORT_FILE_ABSENT', self.check(None)['missing'])

    def test_abstention_complete(self):
        body = ('EDIT_APPLIED=NO ABSTAIN. candidate.original.sdrf.tsv evidence/projects.json '
                'SCIENCE_APPROVED=NO SUBMISSION_ALLOWED=NO ' + 'x' * 300)
        self.assertTrue(self.check(body)['complete'])

    def test_both_modes_is_incomplete(self):
        body = 'EDIT_APPLIED=NO EDIT_APPLIED=YES ABSTAIN ' + 'x' * 300
        self.assertIn('EXACTLY_ONE_OF_EDIT_APPLIED_YES_OR_NO', self.check(body)['missing'])


class Hook(unittest.TestCase):
    def run_hook(self, env):
        # jcode always pipes the tool input JSON on stdin; never inherit the caller's stdin (hangs over ssh).
        return subprocess.run(['sh', str(HOOK)], env={'PATH': '/usr/bin:/bin', **env},
                              input='{"command":"ls"}', capture_output=True, text=True, timeout=20)

    def test_blocks_on_call_13_and_ignores_other_tools(self):
        with tempfile.TemporaryDirectory() as w:
            env = {'JCODE_HOOK_TOOL_NAME': 'bash', 'PRIDE_BASH_BUDGET_FILE': f'{w}/n', 'PRIDE_BASH_BUDGET': '12'}
            codes = [self.run_hook(env).returncode for _ in range(13)]
            self.assertEqual(codes, [0] * 12 + [2])
            self.assertEqual(self.run_hook({**env, 'JCODE_HOOK_TOOL_NAME': 'read'}).returncode, 0)
            self.assertEqual(Path(f'{w}/n').read_text().strip(), '12')

    def test_fails_closed_without_counter(self):
        self.assertEqual(self.run_hook({'JCODE_HOOK_TOOL_NAME': 'bash'}).returncode, 2)


if __name__ == '__main__':
    os.chdir(HERE)
    unittest.main(verbosity=2)
