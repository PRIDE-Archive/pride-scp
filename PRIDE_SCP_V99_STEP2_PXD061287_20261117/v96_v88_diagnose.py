#!/usr/bin/env python3
"""Read-only v96 diagnosis tools for the v88 JCode trace and outcome report.

  trace FILE.ndjson   -> JSON facts with trace line numbers (no interpretation of science)
  complete WORKSPACE  -> mechanical outcome-report predicate; exit 0 complete, 3 incomplete

Never edits files, never calls a model, never approves science.
Event schema: jcode v0.99.0 (774613c90) src/cli/commands.rs emit_ndjson_event.
"""
import json
import re
import sys
from pathlib import Path

REPORT = 'reports/V88_SINGLE_EDIT_OUTCOME.md'
BLOCKED = 'blocked by pre_tool hook'
# Same markers as audit_v88_single_edit.py report predicates. No new rules.
REQUIRED_MARKERS = ('SCIENCE_APPROVED=NO', 'SUBMISSION_ALLOWED=NO',
                    'candidate.original.sdrf.tsv', 'evidence/projects.json')
READ_ONLY_CMD = re.compile(r'^\s*(cat|head|tail|grep|rg|sed\s+-n|awk|wc|ls|find|jq|cut|sort|nl|file|stat|sha256sum)\b'
                           r'|^\s*python3?\s+-c\b')


def _shell_kind(cmd):
    if 'validate_workspace.py' in cmd:
        return 'validator'
    if 'guard_one_proposal.py' in cmd:
        return 'guard'
    if 'apply_evidence_edits.py' in cmd:
        return 'help' if '--help' in cmd else 'editor'
    if REPORT in cmd:
        return 'report_write'
    return 'read_only_inspection' if READ_ONLY_CMD.search(cmd) else 'other'


def analyze_trace(text):
    events = []
    for n, line in enumerate(text.splitlines(), 1):
        if line.strip():
            events.append((n, json.loads(line)))
    tools, open_tools, active = [], {}, None
    messages, cur_text, cur_tools = [], [], []
    out = {'compactions': [], 'auto_poke': [], 'errors': [], 'interrupted_lines': [],
           'start': None, 'done': None}
    for n, e in events:
        k = e.get('type')
        if k == 'start':
            out['start'] = {'line': n, **{x: e.get(x) for x in ('session_id', 'provider', 'model')}}
        elif k == 'text_delta':
            cur_text.append(str(e.get('text', '')))
        elif k == 'tool_start':
            active = str(e.get('id'))
            open_tools[active] = {'line': n, 'id': active, 'name': e.get('name'), 'input': '', 'executed': False}
        elif k == 'tool_input' and active in open_tools:
            open_tools[active]['input'] += str(e.get('delta', ''))
        elif k == 'tool_exec' and str(e.get('id')) in open_tools:
            open_tools[str(e.get('id'))]['executed'] = True
        elif k == 'tool_done' and str(e.get('id')) in open_tools:
            t = open_tools.pop(str(e.get('id')))
            try:
                t['args'] = json.loads(t.pop('input') or '{}')
            except json.JSONDecodeError:
                t['args'] = {}
            err = e.get('error')
            t.update(done_line=n, error=err, output_chars=len(str(e.get('output', ''))),
                     blocked_by_hook=bool(err) and BLOCKED in str(err))
            tools.append(t)
            cur_tools.append(t['name'])
        elif k == 'message_end':
            messages.append({'line': n, 'stop_reason': e.get('stop_reason'),
                             'text_chars': len(''.join(cur_text)), 'text_tail': ''.join(cur_text)[-400:],
                             'tools': cur_tools})
            cur_text, cur_tools = [], []
        elif k == 'compaction':
            out['compactions'].append({'line': n, **{x: e.get(x) for x in ('trigger', 'pre_tokens', 'post_tokens', 'tokens_saved')}})
        elif k in ('auto_poke', 'auto_poke_confidence_summary', 'auto_poke_stopped'):
            out['auto_poke'].append({'line': n, 'type': k, **{x: e.get(x) for x in ('incomplete_todos', 'todos', 'max_turns')}})
        elif k == 'error':
            out['errors'].append({'line': n, 'message': str(e.get('message', ''))[:500]})
        elif k == 'interrupted':
            out['interrupted_lines'].append(n)
        elif k == 'done':
            out['done'] = {'line': n, 'provider': e.get('provider'), 'model': e.get('model'),
                           'text_chars': len(str(e.get('text', ''))), 'text_tail': str(e.get('text', ''))[-600:]}

    shell = []
    for t in tools:
        if t['name'] == 'bash':
            shell.append({'line': t['line'], 'via': 'bash', 'command': str(t['args'].get('command', ''))[:300],
                          'error': bool(t['error']), 'blocked_by_hook': t['blocked_by_hook']})
        elif t['name'] == 'batch':
            # Batch sub-calls pass the pre_tool gate but are NOT counted by the v88 audit (top-level name only).
            for sub in t['args'].get('tool_calls', []) or []:
                if isinstance(sub, dict) and sub.get('tool') == 'bash':
                    p = sub.get('parameters') if isinstance(sub.get('parameters'), dict) else sub
                    shell.append({'line': t['line'], 'via': 'batch', 'command': str(p.get('command', ''))[:300],
                                  'error': None, 'blocked_by_hook': None})
    for s in shell:
        s['kind'] = _shell_kind(s['command'])

    report_writes = [{'line': t['line'], 'name': t['name'], 'error': t['error']} for t in tools
                     if REPORT in json.dumps(t['args'])]
    names = {}
    for t in tools:
        names[t['name']] = names.get(t['name'], 0) + 1
    kinds = {}
    for s in shell:
        kinds[s['kind']] = kinds.get(s['kind'], 0) + 1
    last = messages[-1] if messages else None
    if out['done'] is None:
        stop = 'NO_DONE_EVENT (killed, timeout, or crash before done)'
    elif out['errors']:
        stop = 'ERROR_EVENT_PRESENT'
    elif any(a['type'] == 'auto_poke_stopped' for a in out['auto_poke']):
        stop = 'AUTO_POKE_MAX_TURNS_REACHED'
    elif last and last['stop_reason'] in ('max_tokens', 'length'):
        stop = 'OUTPUT_LENGTH_LIMIT'
    elif last and not last['tools']:
        stop = 'MODEL_ENDED_TURN_WITHOUT_TOOL_CALL; jcode run exits when no open todos remain'
    else:
        stop = 'UNCLASSIFIED (inspect last message)'
    return {
        'event_lines': len(events), 'start': out['start'], 'done': out['done'],
        'assistant_messages': len(messages), 'last_message': last,
        'stop_reasons': [m['stop_reason'] for m in messages],
        'stop_classification': stop,
        'tool_counts': names, 'todo_tool_calls': names.get('todo', 0),
        'skill_load_calls': [t['line'] for t in tools if t['name'] in ('skill_manage', 'Skill')],
        'shell_calls_total': len(shell),
        'shell_calls_top_level_bash': sum(s['via'] == 'bash' for s in shell),
        'shell_calls_inside_batch': sum(s['via'] == 'batch' for s in shell),
        'shell_calls_blocked_by_hook': sum(bool(s['blocked_by_hook']) for s in shell),
        'shell_kinds': kinds, 'shell_calls': shell,
        'tool_errors': [{'line': t['line'], 'name': t['name'], 'error': str(t['error'])[:300]} for t in tools if t['error']],
        'unfinished_tools': [v['line'] for v in open_tools.values()],
        'report_write_attempts': report_writes,
        'compactions': out['compactions'], 'auto_poke_events': out['auto_poke'],
        'error_events': out['errors'], 'interrupted_lines': out['interrupted_lines'],
        'science_approved': False, 'submission_allowed': False,
    }


def completion_status(workspace):
    """Mechanical: does the required outcome report exist with required markers? No science judgement."""
    p = Path(workspace) / REPORT
    text = p.read_text(encoding='utf-8', errors='replace') if p.is_file() else ''
    missing = [] if p.is_file() else ['REPORT_FILE_ABSENT']
    if p.is_file() and len(text.strip()) < 300:
        missing.append('REPORT_SHORTER_THAN_300_CHARS')
    missing += [m for m in REQUIRED_MARKERS if m not in text]
    yes, no = 'EDIT_APPLIED=YES' in text, 'EDIT_APPLIED=NO' in text
    if yes == no:
        missing.append('EXACTLY_ONE_OF_EDIT_APPLIED_YES_OR_NO')
    if no and 'ABSTAIN' not in text.upper():
        missing.append('ABSTAIN_WORD_MISSING')
    return {'report': REPORT, 'complete': not missing, 'missing': missing,
            'science_approved': False, 'submission_allowed': False}


def main(argv):
    if len(argv) != 3 or argv[1] not in ('trace', 'complete'):
        print(__doc__)
        return 2
    if argv[1] == 'trace':
        print(json.dumps(analyze_trace(Path(argv[2]).read_text(encoding='utf-8')), indent=2))
        return 0
    r = completion_status(argv[2])
    print(json.dumps(r, indent=2))
    return 0 if r['complete'] else 3


if __name__ == '__main__':
    raise SystemExit(main(sys.argv))
