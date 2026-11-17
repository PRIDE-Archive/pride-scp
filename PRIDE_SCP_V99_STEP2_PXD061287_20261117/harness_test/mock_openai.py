#!/usr/bin/env python3
"""Scripted OpenAI-compatible SSE endpoint for testing pinned jcode harness behavior offline.

No model. Each POST /v1/chat/completions returns the next scripted assistant step:
  turn 1: todo write (2 open todos)
  turns 2..15: one bash call each (14 calls; hook must block #13 and #14)
  turn 16: plain text, no tool call (todos still open -> native auto-poke must continue)
  turn 17: todo update marking all completed
  then: plain text "DONE" forever.
Logs every request's last message role/content to requests.jsonl.
"""
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

STEP = {'n': 0}
LOG = open(sys.argv[2] if len(sys.argv) > 2 else 'requests.jsonl', 'a')


def plan():
    n = STEP['n']
    STEP['n'] += 1
    if n == 0:
        return ('tool', 'todo', {'intent': 'plan', 'todos': [
            {'id': 'a', 'content': 'step a', 'status': 'pending', 'priority': 'high', 'confidence': 'plausible'},
            {'id': 'b', 'content': 'step b', 'status': 'pending', 'priority': 'high', 'confidence': 'plausible'}]})
    if 1 <= n <= 14:
        return ('tool', 'bash', {'intent': f'call {n}', 'command': f'echo BASH_CALL_{n}'})
    if n == 15:
        return ('text', 'Stopping early on purpose.', None)
    if n == 16:
        # v97b primer form: full list; completion_confidence=validated (plausible->validated is not a spike).
        return ('tool', 'todo', {'intent': 'finish', 'todos': [
            {'id': 'a', 'content': 'step a', 'status': 'completed', 'priority': 'high', 'confidence': 'plausible', 'completion_confidence': 'validated'},
            {'id': 'b', 'content': 'step b', 'status': 'cancelled', 'priority': 'high', 'confidence': 'plausible'}]})
    return ('text', 'DONE', None)


def chunk(obj):
    return ('data: ' + json.dumps(obj) + '\n\n').encode()


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        body = json.dumps({'object': 'list', 'data': [{'id': 'mock', 'object': 'model'}]}).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers.get('Content-Length', 0))) or b'{}')
        msgs = req.get('messages', [])
        last = msgs[-1] if msgs else {}
        kind, a, b = plan()
        LOG.write(json.dumps({'step': STEP['n'] - 1, 'reply': kind, 'n_messages': len(msgs), 'last_role': last.get('role'),
                              'last_content': str(last.get('content'))[:600]}) + '\n')
        LOG.flush()
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        if kind == 'text':
            self.wfile.write(chunk({'choices': [{'index': 0, 'delta': {'role': 'assistant', 'content': a}}]}))
            self.wfile.write(chunk({'choices': [{'index': 0, 'delta': {}, 'finish_reason': 'stop'}],
                                    'usage': {'prompt_tokens': 10, 'completion_tokens': 2}}))
        else:
            tc = {'index': 0, 'id': f'call_{STEP["n"]}', 'type': 'function',
                  'function': {'name': a, 'arguments': json.dumps(b)}}
            self.wfile.write(chunk({'choices': [{'index': 0, 'delta': {'role': 'assistant', 'tool_calls': [tc]}}]}))
            self.wfile.write(chunk({'choices': [{'index': 0, 'delta': {}, 'finish_reason': 'tool_calls'}],
                                    'usage': {'prompt_tokens': 10, 'completion_tokens': 2}}))
        self.wfile.write(b'data: [DONE]\n\n')
        self.wfile.flush()


if __name__ == '__main__':
    ThreadingHTTPServer(('127.0.0.1', int(sys.argv[1])), H).serve_forever()
