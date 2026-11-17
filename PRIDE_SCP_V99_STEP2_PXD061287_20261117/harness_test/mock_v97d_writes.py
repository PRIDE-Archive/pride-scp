#!/usr/bin/env python3
"""v97d scripted mock: proves write gate + report linter feedback reach the model through real jcode.

Steps: todo(open) -> write JCODE_OUTCOME.md (must be BLOCKED) -> write V88 report with lowercase
markers (linter must print missing markers) -> write fixed report (linter: present) -> todo(final) -> text.
"""
import json
import os
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

STEP = {'n': 0}
LOG = open(sys.argv[2], 'a')
FINAL = json.load(open(os.environ['V97C_FINAL_TODO']))
OPEN = {'todos': [dict(t, status='pending', **({} if True else {})) for t in FINAL['todos']]}
for t in OPEN['todos']:
    t.pop('completion_confidence', None)
BAD = 'EDIT_APPLIED=NO\nDECISION=ABSTAIN\nSCIENCE_APPROVED=no\nSUBMISSION_ALLOWED=no\n' + 'x' * 320
GOOD = ('EDIT_APPLIED=NO\nDECISION=ABSTAIN\nSCIENCE_APPROVED=NO\nSUBMISSION_ALLOWED=NO\n'
        'SOURCES_CITED=candidate.original.sdrf.tsv candidate.sdrf.tsv evidence/projects.json\n' + 'y' * 320)
SCRIPT = [('todo', OPEN),
          ('write', {'file_path': 'reports/JCODE_OUTCOME.md', 'content': 'legacy'}),
          ('write', {'file_path': 'reports/V88_SINGLE_EDIT_OUTCOME.md', 'content': BAD}),
          ('write', {'file_path': 'reports/V88_SINGLE_EDIT_OUTCOME.md', 'content': GOOD}),
          ('todo', {'todos': [dict(x, completion_confidence='cancelled') if x['id'] == 's5' else x for x in FINAL['todos']]}),
          ('read', {'file_path': 'ROW_BRANCH_EVIDENCE.tsv'}),
          ('websearch', {'query': 'PXD041388 blank control', 'intent': 'test'}),
          # v98c: exact v98b 27b failure shapes (todos as JSON string + non-object plan; case-only path)
          ('todo', {'plan': '<understands_user_intent>complete', 'todos': json.dumps(OPEN['todos'])}),
          ('read', {'file_path': 'validation/latest.json'}),
          # v98e: v98d 27b batch shapes (tool_calls as JSON string; item missing "tool") + read line as string
          ('batch', {'intent': 'p', 'tool_calls': json.dumps([{'tool': 'read', 'file_path': 'evidence/ROW_BRANCH_EVIDENCE.tsv'}])}),
          # v98f: v98e 27b 32269509 shape: valid JSON list followed by trailing junk
          ('batch', {'intent': 'p', 'tool_calls': json.dumps([{'tool': 'read', 'file_path': 'evidence/ROW_BRANCH_EVIDENCE.tsv'}]) + ']}'}),
          ('todo', {'todos': [dict(x, status='superseded') if x['id'] == 's5' else x for x in OPEN['todos']]}),
          # v98g: v98f 27b 32306528 shape
          ('bg', {'action': 'wait', 'latest': True, 'intent': 'Wait for validator', 'max_wait_seconds': 5}),
          # v98i: v98h 27b edit shapes (stray-quote keys; file_path only inside edits[0])
          ('edit', {'file_path': 'reports/V88_SINGLE_EDIT_OUTCOME.md', 'intent': 'x', 'old_string"': 'SUBMISSION_ALLOWED=NO', 'new_string"': 'SUBMISSION_ALLOWED=NO '}),
          ('edit', {'intent': 'x', 'edits': [{'file_path': 'reports/V88_SINGLE_EDIT_OUTCOME.md', 'old_string': 'SUBMISSION_ALLOWED=NO ', 'new_string': 'SUBMISSION_ALLOWED=NO'}]}),
          ('batch', {'intent': 'p', 'tool_calls': [{'file_path': 'evidence/ROW_BRANCH_EVIDENCE.tsv', 'intent': 'x'}]}),
          ('read', {'file_path': 'evidence/ROW_BRANCH_EVIDENCE.tsv', 'start_line': '1', 'end_line': '2'}),
          # v98b 27b final shape: completed with confidence validated and NO completion_confidence
          ('todo', {'todos': [dict({k: v for k, v in x.items() if k != 'completion_confidence'},
                                   confidence='validated' if x['status'] == 'completed' else x['confidence'])
                              for x in FINAL['todos']]})]


def chunk(o):
    return ('data: ' + json.dumps(o) + '\n\n').encode()


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers.get('Content-Length', 0))) or b'{}')
        msgs = req.get('messages', [])
        n = STEP['n']
        STEP['n'] += 1
        LOG.write(json.dumps({'step': n, 'last_role': (msgs[-1] if msgs else {}).get('role'),
                              'last_content': str((msgs[-1] if msgs else {}).get('content'))}) + '\n')
        LOG.flush()
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        if n < len(SCRIPT):
            name, args = SCRIPT[n]
            tc = {'index': 0, 'id': f'c{n}', 'type': 'function', 'function': {'name': name, 'arguments': json.dumps(args)}}
            self.wfile.write(chunk({'choices': [{'index': 0, 'delta': {'role': 'assistant', 'tool_calls': [tc]}}]}))
            self.wfile.write(chunk({'choices': [{'index': 0, 'delta': {}, 'finish_reason': 'tool_calls'}]}))
        else:
            self.wfile.write(chunk({'choices': [{'index': 0, 'delta': {'role': 'assistant', 'content': 'DONE'}}]}))
            self.wfile.write(chunk({'choices': [{'index': 0, 'delta': {}, 'finish_reason': 'stop'}]}))
        self.wfile.write(b'data: [DONE]\n\n')


if __name__ == '__main__':
    ThreadingHTTPServer(('127.0.0.1', int(sys.argv[1])), H).serve_forever()
