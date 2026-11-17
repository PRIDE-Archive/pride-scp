#!/usr/bin/env python3
"""Supplemental read-only claim-vs-trace audit for v88-style outcome reports.

Does not change or replace the v88 audit. Never edits files, never approves science.
Checks two mechanical things a reader cannot see from the report alone:
  1. Every evidence/*.tsv|json|md|txt file the report names was opened by a read/grep/bash tool in the trace
     (an `ls` listing does not count as inspection).
  2. A "Bash calls: N" style statement in the report equals the executed bash count in the trace.
Usage: v97_claim_audit.py TRACE.ndjson REPORT.md [EVIDENCE_NAMES_COMMA_LIST]  -> JSON; exit 0 clean, 3 overclaim found.
ponytail: a name is flagged when the report mentions it, even as a next action; a reviewer reads the list.
"""
import json
import re
import sys

INSPECT_TOOLS = {'read', 'grep', 'agentgrep', 'bash', 'batch'}
BLOCK = 'blocked by pre_tool hook'


def audit(trace_text, report, evidence_names=None):
    ev = [json.loads(l) for l in trace_text.splitlines() if l.strip()]
    cur, calls = None, {}
    for e in ev:
        if e.get('type') == 'tool_start':
            cur = e.get('id')
            calls[cur] = {'name': e.get('name'), 'input': '', 'error': None}
        elif e.get('type') == 'tool_input' and cur in calls:
            calls[cur]['input'] += str(e.get('delta', ''))
        elif e.get('type') == 'tool_done' and e.get('id') in calls:
            calls[e['id']]['error'] = e.get('error')
    ok = [c for c in calls.values() if not c['error']]
    inspected = ' '.join(c['input'] for c in ok if c['name'] in INSPECT_TOOLS).lower()
    named = sorted(set(re.findall(r'\b([A-Za-z0-9_]+\.(?:tsv|json|md|txt))\b', report)))
    if evidence_names:
        allowed = {n.lower() for n in evidence_names}
        evidence_named = [f for f in named if f.lower() in allowed]
    else:
        evidence_named = [f for f in named if f not in ('V88_SINGLE_EDIT_OUTCOME.md', 'AGENTS.md', 'TASK.md', 'LATEST.json')]
    not_opened = [f for f in evidence_named if f.lower() not in inspected]
    executed_bash = sum(1 for c in ok if c['name'] == 'bash') + sum(
        1 for c in calls.values() if c['name'] == 'bash' and c['error'] and BLOCK not in str(c['error']))
    stated = [int(m) for m in re.findall(r'[Bb]ash calls?\D{0,12}(\d+)', report)]
    count_mismatch = [s for s in stated if s != executed_bash]
    return {'files_named_in_report': evidence_named, 'named_but_never_opened': not_opened,
            'executed_bash_in_trace': executed_bash, 'bash_counts_stated_in_report': stated,
            'bash_count_mismatch': count_mismatch,
            'clean': not not_opened and not count_mismatch,
            'science_approved': False, 'submission_allowed': False}


if __name__ == '__main__':
    names = sys.argv[3].split(',') if len(sys.argv) > 3 else None
    r = audit(open(sys.argv[1]).read(), open(sys.argv[2], encoding='utf-8', errors='replace').read(), names)
    print(json.dumps(r, indent=2))
    raise SystemExit(0 if r['clean'] else 3)
