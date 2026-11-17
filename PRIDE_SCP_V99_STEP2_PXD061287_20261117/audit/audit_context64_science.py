#!/usr/bin/env python3
"""Independent JCode/Ollama 64K runtime evidence audit. No agent orchestration."""
import argparse
from collections import Counter
import json
from pathlib import Path

import os
MODEL = os.environ.get('PRIDE_AUDIT_MODEL', 'qwen3.5:9b')
CONTEXT = 65536


def parse_ollama_ps(ps_text):
    lines = [line.strip() for line in ps_text.splitlines() if line.strip()]
    if not lines:
        return None
    header = lines[0].split()
    if 'CONTEXT' not in header:
        return None
    # `ollama ps` column titles are aligned, but SIZE and PROCESSOR values
    # contain spaces (e.g. "8.0 GB", "100% GPU"). Header token indices do
    # not match data token indices. Select the standalone numeric context.
    for line in lines[1:]:
        fields = line.split()
        if fields and fields[0] == MODEL:
            values = [int(field) for field in fields[1:]
                      if field.isdecimal() and 4 <= len(field) <= 7]
            return values[-1] if values else None
    return None


def assess(trace_text, ps_text):
    events = []
    for line_no, raw in enumerate(trace_text.splitlines(), 1):
        if not raw.strip():
            continue
        try:
            event = json.loads(raw)
        except json.JSONDecodeError as e:
            raise ValueError(f'invalid JCode trace line {line_no}: {e}') from e
        if not isinstance(event, dict):
            raise ValueError(f'non-object JCode trace line {line_no}')
        events.append(event)
    counts = Counter(e.get('type', 'unknown') for e in events)
    starts = {str(e.get('id')): e.get('name') for e in events if e.get('type') == 'tool_start'}
    completed = [e for e in events if e.get('type') == 'tool_done' and
                 str(e.get('id')) in starts and e.get('error') is None]
    context = parse_ollama_ps(ps_text)
    compact = [{'pre_tokens': e.get('pre_tokens'), 'post_tokens': e.get('post_tokens'),
                'trigger': e.get('trigger')} for e in events if e.get('type') == 'compaction']
    problems = []
    if counts['start'] != 1 or counts['done'] != 1:
        problems.append('JCODE_START_OR_FINAL_DONE_NOT_ONE')
    if not completed:
        problems.append('NO_COMPLETED_NATIVE_TOOL')
    if context != CONTEXT:
        problems.append('OLLAMA_CONTEXT_NOT_65536')
    if counts['error']:
        problems.append('JCODE_ERROR_EVENTS_PRESENT')
    return {'model': MODEL, 'ollama_allocated_context_tokens': context,
            'jcode_start_count': counts['start'], 'jcode_done_count': counts['done'],
            'native_tools_completed_without_error': len(completed),
            'tools_completed': [starts[str(e.get('id'))] for e in completed],
            'compaction_count': len(compact), 'compactions': compact,
            'event_counts': dict(counts), 'problems': problems,
            'context_runtime_verified': not problems,
            'full_science_completion': 'CHECK_INDEPENDENT_DOMAIN_AND_SOURCE_AUDITS',
            'science_approved': False, 'submission_allowed': False}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--trace', type=Path, required=True)
    ap.add_argument('--ollama-ps', type=Path, required=True)
    ap.add_argument('--out', type=Path, required=True)
    args = ap.parse_args()
    try:
        result = assess(args.trace.read_text(encoding='utf-8'),
                        args.ollama_ps.read_text(encoding='utf-8', errors='replace'))
    except (ValueError, OSError) as e:
        print('AUTONOMOUS_CONTEXT=ERROR', str(e))
        return 2
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(result, indent=2, sort_keys=True) + '\n', encoding='utf-8')
    print('AUTONOMOUS_CONTEXT_ALLOCATED=' + str(result['ollama_allocated_context_tokens']))
    print('AUTONOMOUS_JCODE_COMPACTIONS=' + str(result['compaction_count']))
    print('AUTONOMOUS_CONTEXT_AUDIT=' + ('PASS' if result['context_runtime_verified'] else 'FAIL'))
    for problem in result['problems']:
        print('AUTONOMOUS_CONTEXT_PROBLEM=' + problem)
    return 0 if result['context_runtime_verified'] else 2


if __name__ == '__main__':
    raise SystemExit(main())
