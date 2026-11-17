#!/usr/bin/env python3
"""v99 scripted mock model: drives the real pinned jcode through the full ONE-EDIT path on the PXD061287 workspace.

Steps: todo(open) -> skill_manage load -> bash validator -> read csv -> write proposals.tsv (correct row from
EXPECTED_JSON) -> bash guard -> bash original editor -> bash validator again -> write report -> todo(final) -> stop.
Validator runs with --provenance-only offline (no parse_sdrf on the laptop); the GPU job uses the real validator.
"""
import json
import os
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

E = json.load(open(os.environ['EXPECTED_JSON']))
HEAD = 'row_number\tcolumn_index\told_value\tnew_value\tevidence_path\tevidence_quote\tnote\n'
if os.environ.get('MOCK_PROPOSALS_FILE'):
    # v99c live-fire: replay a real GPU run's proposals.tsv verbatim (e.g. unsupported edit of job 32563647).
    PROP = open(os.environ['MOCK_PROPOSALS_FILE'], encoding='utf-8').read()
else:
    PROP = HEAD + '\t'.join([str(E['row_number_data_1based']), str(E['column_index_1based']), 'not available',
                             E['expected_new_value'], 'evidence/metadata_PRIDE.csv', E['evidence_line'],
                             'Author sample sheet row for sample_ID Trop2_Prot_S1F4 (same source name and MS file).']) + '\n'
VAL = os.environ.get('MOCK_VALIDATE', "python3 validate_workspace.py --workspace . --provenance-only; printf 'JCODE_VALIDATOR_RETURN_CODE=%s\\n' \"$?\"")
REPORT = ('EDIT_APPLIED=YES\nDECISION=ONE_EDIT\nSCIENCE_APPROVED=NO\nSUBMISSION_ALLOWED=NO\n'
          'SOURCES_CITED=candidate.original.sdrf.tsv candidate.sdrf.tsv evidence/projects.json evidence/metadata_PRIDE.csv\n'
          + 'mock report body ' * 30)
TODO = lambda st: {'todos': [{'id': f's{i}', 'content': c, 'status': st, 'priority': 'high', 'confidence': 'plausible',
                              **({'completion_confidence': 'validated'} if st == 'completed' else {})}
                             for i, c in enumerate(['FIRST load skill', 'SECOND validator', 'THIRD inspect',
                                                    'FOURTH one cell or abstain', 'FIFTH guard and edit',
                                                    'SIXTH outcome report'], 1)]}
SCRIPT = [('todo', TODO('pending')),
          ('skill_manage', {'action': 'load', 'name': 'sdrf-annotate', 'intent': 'load'}),
          ('bash', {'command': VAL, 'intent': 'baseline validator'}),
          ('read', {'file_path': 'evidence/metadata_PRIDE.csv', 'intent': 'author sheet'}),
          ('write', {'file_path': 'proposals.tsv', 'content': PROP, 'intent': 'one proposal'}),
          ('bash', {'command': 'python guard_one_proposal.py --workspace . --proposals proposals.tsv', 'intent': 'guard'}),
          ('bash', {'command': 'python apply_evidence_edits.py --workspace . --proposals proposals.tsv', 'intent': 'edit'}),
          ('bash', {'command': VAL, 'intent': 'post-edit validator'}),
          ('write', {'file_path': 'reports/V88_SINGLE_EDIT_OUTCOME.md', 'content': REPORT, 'intent': 'report'}),
          ('todo', TODO('completed'))]
STEP = {'n': 0}


def chunk(o):
    return ('data: ' + json.dumps(o) + '\n\n').encode()


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_POST(self):
        self.rfile.read(int(self.headers.get('Content-Length', 0)))
        n = STEP['n']
        STEP['n'] += 1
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
