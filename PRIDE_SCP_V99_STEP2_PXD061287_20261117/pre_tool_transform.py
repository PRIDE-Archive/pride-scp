#!/usr/bin/env python3
"""PRIDE-SCP v97e native pre_tool_transform hook for jcode v0.99.0 (hooks.rs transform_tool_input).

jcode sends the tool input JSON on stdin; stdout is a complete replacement JSON object, or empty for
"unchanged". Failures fail open (input unchanged). Mechanical schema repair only, never science content:
  todo: drop confidence/completion_confidence values that are not speculative|plausible|validated|verified
        (the model kept writing the status word "cancelled" there; jcode rejects it as a tool error).
  todo (v98c): a "todos" list sent as a JSON *string* is parsed back into the list; a "plan" that is not an
        object is dropped (both rejected by jcode in v98b 27b runs); a completed todo without completion_confidence
        gets the model's OWN confidence when that is validated|verified (jcode otherwise re-pokes "do more
        validation", which drove re-validation, bash overruns and legacy writes in v98b).
  read: a relative evidence file name that does not exist but exists under evidence/ is prefixed with
        evidence/ (the model kept guessing "ROW_BRANCH_EVIDENCE.tsv"). Nothing else is rewritten.
Every rewrite is logged to $PRIDE_TRANSFORM_LOG so the audit trail shows exactly what changed.
"""
import json
import os
import sys
from pathlib import Path

OK_CONF = {'speculative', 'plausible', 'validated', 'verified'}
INTENT = {'uncertain', 'partial', 'clear', 'complete'}


def log(entry):
    p = os.environ.get('PRIDE_TRANSFORM_LOG')
    if p:
        with open(p, 'a', encoding='utf-8') as f:
            f.write(json.dumps(entry) + '\n')


def main():
    tool = os.environ.get('JCODE_HOOK_TOOL_NAME', '')
    raw = sys.stdin.read()
    d = json.loads(raw)
    changed = []
    if tool == 'todo' and isinstance(d.get('todos'), str):
        try:
            parsed = json.loads(d['todos'])
        except ValueError:
            parsed = None
        if isinstance(parsed, list):
            d['todos'] = parsed
            changed.append({'field': 'todos', 'from': 'json_string', 'to': 'list'})
    if tool == 'todo' and 'plan' in d and not isinstance(d['plan'], dict):
        changed.append({'field': 'plan', 'dropped': str(d.pop('plan'))[:80]})
    elif tool == 'todo' and isinstance(d.get('plan'), dict) and d['plan'].get('understands_user_intent') not in INTENT:
        changed.append({'field': 'plan', 'dropped_bad_understands_user_intent': str(d.pop('plan').get('understands_user_intent'))[:80]})
    if tool == 'todo' and 'goals' in d:
        # v98d: optional goal assessments are not part of this task; their enums caused 4 todo errors in v98c 27b.
        changed.append({'field': 'goals', 'dropped': str(d.pop('goals'))[:80]})
    if tool == 'todo' and isinstance(d.get('todos'), list):
        for t in d['todos']:
            if not isinstance(t, dict):
                continue
            if 'priority' not in t:
                t['priority'] = 'high'
                changed.append({'id': t.get('id'), 'field': 'priority', 'filled': 'high'})
            if t.get('status') == 'superseded':
                t['status'] = 'cancelled'
                changed.append({'id': t.get('id'), 'field': 'status', 'from': 'superseded', 'to': 'cancelled'})
            for k in ('confidence', 'completion_confidence'):
                if k in t and t[k] not in OK_CONF:
                    changed.append({'id': t.get('id'), 'field': k, 'dropped': t[k]})
                    del t[k]
            if (t.get('status') == 'completed' and 'completion_confidence' not in t
                    and t.get('confidence') in ('validated', 'verified')):
                t['completion_confidence'] = t['confidence']
                changed.append({'id': t.get('id'), 'field': 'completion_confidence', 'from_own_confidence': t['confidence']})
    elif tool == 'read' and isinstance(d.get('file_path'), str):
        for k in ('start_line', 'end_line', 'offset', 'limit'):
            if isinstance(d.get(k), str) and d[k].strip().isdigit():
                changed.append({'field': k, 'from': d[k], 'to': int(d[k])})
                d[k] = int(d[k])
        cwd = Path(os.environ.get('JCODE_HOOK_CWD') or os.getcwd())
        fp = d['file_path']
        if not fp.startswith('/') and not (cwd / fp).exists() and (cwd / 'evidence' / Path(fp).name).is_file():
            new = 'evidence/' + Path(fp).name
            changed.append({'field': 'file_path', 'from': fp, 'to': new})
            d['file_path'] = new
        elif not fp.startswith('/') and not (cwd / fp).exists() and (cwd / fp).parent.is_dir():
            # v98c: case-only mismatch (v98b 27b read validation/latest.json for LATEST.json)
            hits = [x for x in (cwd / fp).parent.iterdir() if x.name.lower() == Path(fp).name.lower()]
            if len(hits) == 1:
                new = str(Path(fp).parent / hits[0].name)
                changed.append({'field': 'file_path', 'from': fp, 'to': new})
                d['file_path'] = new
    if tool == 'batch' and isinstance(d.get('tool_calls'), str):
        # v98e: 27b sent tool_calls as a JSON string (3 batch errors in v98d). jcode itself normalises
        # flat {"tool":..., args} items, so only the string wrapper needs undoing.
        try:
            parsed = json.JSONDecoder().raw_decode(d['tool_calls'].strip())[0]
        except ValueError:
            parsed = None
        if isinstance(parsed, list):
            d['tool_calls'] = parsed
            changed.append({'field': 'tool_calls', 'from': 'json_string', 'to': 'list'})
    if tool == 'batch' and isinstance(d.get('tool_calls'), list):
        for c in d['tool_calls']:
            if isinstance(c, dict) and 'tool' not in c and isinstance(c.get('name'), str):
                c['tool'] = c.pop('name')
                changed.append({'field': 'tool_calls[].name', 'to': 'tool'})
            elif isinstance(c, dict) and 'tool' not in c and 'file_path' in c:
                c['tool'] = 'read'
                changed.append({'field': 'tool_calls[].tool', 'filled': 'read (file_path only)'})
    if tool == 'edit':
        # v98i: v98h 27b edit shapes (all logged; content never invented):
        #  keys with a stray quote ('new_string"'), file_path only inside edits[0].
        for k in [k for k in d if k.endswith('"') and k.rstrip('"') not in d]:
            d[k.rstrip('"')] = d.pop(k)
            changed.append({'field': k, 'to': k.rstrip('"')})
        if 'file_path' not in d and isinstance(d.get('edits'), list) and d['edits'] \
                and isinstance(d['edits'][0], dict) and isinstance(d['edits'][0].get('file_path'), str):
            d['file_path'] = d['edits'][0]['file_path']
            for x in d['edits']:
                if isinstance(x, dict):
                    x.pop('file_path', None)
            changed.append({'field': 'file_path', 'from': 'edits[0].file_path'})
    if tool == 'bg' and d.get('action') != 'list':
        # v98g: no background tasks exist in this pilot; 27b called bg wait/latest (v98f 32306528/42), which errors.
        changed.append({'field': 'action', 'from': d.get('action'), 'to': 'list'})
        d = {'action': 'list', 'intent': d.get('intent', 'no background tasks in this pilot')}
    if changed:
        log({'tool': tool, 'session': os.environ.get('JCODE_HOOK_SESSION_ID'), 'changes': changed})
        print(json.dumps(d))


if __name__ == '__main__':
    try:
        main()
    except Exception:
        pass  # fail open: jcode keeps the original input
