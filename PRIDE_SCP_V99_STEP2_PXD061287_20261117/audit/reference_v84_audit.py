#!/usr/bin/env python3
"""Read-only domain audit for JCode v84 skill-guided SDRF mapping.

This is a post-run checker. It does not invoke the model, alter science, or
convert scientific claims into approvals. SCIENCE_APPROVED and SUBMISSION_ALLOWED
remain false even on a technical PASS.
"""
import argparse
from collections import Counter
import csv
import hashlib
import json
from pathlib import Path
import re

BASELINE = '8de9170cbecd5c8b843330afaf14facfbf06bcd7beda2868d25fe50528eca7af'
LOCK = 'a109f83ce16a14685ca70a4fbd2d67e1915f8cc7fcff7997d4f24ee358d32d69'
SKILL_SHA = '778959ab694ccdac8d55e6151b1d1652f4c1c68e814c4bb2a62d9fdffeb6bd57'
UPSTREAM = '1ea3d2fa3eb3517c74e0f35c283c8cd62e46ed42'
SPEC = 'dc9be283dd1d7eb1ae6128d3cbbbd890208da73a'
PROFILE = 'pride_ollama_64k_v84'
MODEL = 'qwen3.5:9b'


def digest(path):
    h = hashlib.sha256()
    with Path(path).open('rb') as handle:
        for blob in iter(lambda: handle.read(1024 * 1024), b''):
            h.update(blob)
    return h.hexdigest()


def parse_events(text):
    events = [json.loads(line) for line in text.splitlines() if line.strip()]
    if not all(isinstance(event, dict) for event in events):
        raise ValueError('Non-object trace event')
    starts, args, tools = {}, {}, []
    active = None
    for e in events:
        k = e.get('type')
        tid = str(e.get('id') or active or '')
        if k == 'tool_start':
            if not tid:
                raise ValueError('Tool start without an identifier')
            starts[tid] = {'name': e.get('name'), 'executed': False}
            args[tid] = ''
            active = tid
        elif k == 'tool_input' and tid in args:
            args[tid] += str(e.get('delta', ''))
        elif k == 'tool_exec' and tid in starts:
            starts[tid]['executed'] = True
        elif k == 'tool_done' and tid in starts:
            t = starts.pop(tid)
            try:
                t['args'] = json.loads(args.pop(tid, ''))
            except json.JSONDecodeError:
                t['args'] = {}
            t.update({'completed': True, 'output': str(e.get('output', '')), 'error': e.get('error')})
            tools.append(t)
            if active == tid:
                active = None
    return events, tools, starts


def command(t):
    if not isinstance(t.get('args'), dict):
        return ''
    return next((v for k in ('command','cmd','script','shell_command') if isinstance((v := t['args'].get(k)), str)), '')


def skill_loaded(tools):
    return any(t['name'] in ('skill_manage', 'Skill') and t.get('executed') and t.get('completed')
               and t.get('error') is None and isinstance(t['args'], dict)
               and str(t['args'].get('action', '')).lower() == 'load'
               and t['args'].get('name') == 'sdrf-annotate'
               and '## Skill: sdrf-annotate' in t.get('output', '')
               and '**Base directory**:' in t.get('output', '') for t in tools)


def validator_called(tools):
    return any(t['name'] in ('bash', 'shell') and t.get('executed') and t.get('error') is None
               and re.search(r'\bpython(?:3)?\s+validate_workspace\.py\s+', command(t))
               and '--workspace' in command(t) and '/opt/pride-scp/venv/bin/parse_sdrf' in command(t)
               and 'GATE_SUMMARY=' in t.get('output', '')
               and 'VALIDATION_REPORT=' in t.get('output', '') for t in tools)


def report_written(tools):
    for t in tools:
        if t['name'] not in ('write', 'apply_patch', 'bash') or not t.get('executed') or t.get('error') is not None:
            continue
        args = t.get('args', {})
        if not isinstance(args, dict):
            continue
        path = str(args.get('file_path', args.get('path', '')))
        if path.endswith('reports/V84_SDRF_MAPPING.md'):
            return True
        if t['name'] == 'bash' and 'reports/V84_SDRF_MAPPING.md' in command(t):
            return True
    return False


def source_unchanged(src, staged, stage):
    issues = []
    for path, sha in (('candidate.original.sdrf.tsv', BASELINE), ('WORKSPACE_LOCK.json', LOCK)):
        for root in (src, staged):
            if not (root / path).is_file() or digest(root / path) != sha:
                issues.append('FROZEN_INPUT_CHANGED:' + path)
    for root in (src, staged):
        if not (root / 'candidate.sdrf.tsv').is_file() or digest(root / 'candidate.sdrf.tsv') != BASELINE:
            issues.append('CANDIDATE_CHANGED:' + str(root))
    for rel in ('TASK.md', 'validate_workspace.py', 'apply_evidence_edits.py'):
        if digest(src / rel) != digest(staged / rel):
            issues.append('PROTECTED_TOOL_CHANGED:' + rel)
    if digest(staged / 'AGENTS.md') != stage['adapted_agents_sha']:
        issues.append('AGENT_INSTRUCTIONS_CHANGED')
    # Do not permit new or rewritten evidence during this read-only pilot.
    original = {str(p.relative_to(src / 'evidence')): digest(p) for p in (src / 'evidence').rglob('*') if p.is_file()}
    candidate = {str(p.relative_to(staged / 'evidence')): digest(p) for p in (staged / 'evidence').rglob('*') if p.is_file()}
    if original != candidate:
        issues.append('EVIDENCE_TREE_CHANGED')
    for root in (src, staged):
        for p in root.rglob('*'):
            if p.is_symlink():
                issues.append('SYMLINK_IN_WORKSPACE')
                break
    if (src / 'proposals.tsv').exists():
        if not (staged / 'proposals.tsv').is_file() or digest(src / 'proposals.tsv') != digest(staged / 'proposals.tsv'):
            issues.append('PREEXISTING_PROPOSALS_CHANGED')
    elif (staged / 'proposals.tsv').exists():
        issues.append('NEW_PROPOSALS_CREATED_IN_READONLY_PILOT')
    return issues


def assess(src, staged, trace_text, stage, install, provider, context):
    events, tools, unfinished = parse_events(trace_text)
    counts = Counter(e.get('type') for e in events)
    dones = [e for e in events if e.get('type') == 'done']
    issues = source_unchanged(src, staged, stage)
    with (src / 'candidate.original.sdrf.tsv').open(newline='', encoding='utf-8-sig') as handle:
        data = list(csv.reader(handle, delimiter='\t'))
    row_count, column_count = len(data) - 1, len(data[0])
    if (row_count, column_count) != (37, 28):
        issues.append('FROZEN_DIMENSIONS_UNEXPECTED')
    try:
        organ = data[0].index('characteristics[organism]') + 1
        organ_part = data[0].index('characteristics[organism part]') + 1
    except ValueError:
        organ = organ_part = None
    if organ != 2 or organ_part != 3:
        issues.append('FROZEN_COLUMN_MAPPING_UNEXPECTED')
    if not (install.get('upstream_commit') == UPSTREAM and install.get('spec_submodule_commit') == SPEC
            and install.get('source_manifest_sha256') == SKILL_SHA):
        issues.append('OFFICIAL_SKILL_IDENTITY_MISMATCH')
    if provider.get('selected_model') != MODEL or provider.get('resolved_provider') != PROFILE:
        issues.append('PROVIDER_OR_MODEL_MISMATCH')
    if context.get('context_runtime_verified') is not True or context.get('ollama_allocated_context_tokens') != 65536:
        issues.append('RUNTIME_CONTEXT_NOT_PROVEN')
    if len(dones) != 1 or dones[0].get('provider') != PROFILE or dones[0].get('model') != MODEL:
        issues.append('JCODE_FINAL_PROVIDER_OR_MODEL_NOT_PROVEN')
    if unfinished:
        issues.append('UNFINISHED_NATIVE_TOOLS')
    skill_ok = skill_loaded(tools)
    if not skill_ok:
        issues.append('NATIVE_SKILL_LOAD_NOT_PROVEN')
    validator_ok = validator_called(tools)
    if not validator_ok:
        issues.append('NATIVE_VALIDATOR_NOT_PROVEN')
    bash_count = sum(t['name'] == 'bash' for t in tools)
    if bash_count > 12:
        issues.append('READONLY_SHELL_ACTION_BUDGET_EXCEEDED')
    if any(t.get('name') in ('websearch', 'webfetch') for t in tools):
        issues.append('UNEXPECTED_NETWORK_TOOL_USE')
    for t in tools:
        if re.search(r'\bpython(?:3)?\s+apply_evidence_edits\.py\s+', command(t)):
            issues.append('DISALLOWED_EDIT_TOOL_INVOKED')
            break
    report_path = staged / 'reports/V84_SDRF_MAPPING.md'
    report = report_path.read_text(encoding='utf-8', errors='replace') if report_path.is_file() else ''
    if len(report.strip()) < 350 or 'characteristics[organism]' not in report or 'characteristics[organism part]' not in report:
        issues.append('SUBSTANTIVE_MAPPING_REPORT_MISSING')
    if not report_written(tools):
        issues.append('JCODE_REPORT_WRITE_TOOL_NOT_PROVEN')
    if 'SCIENCE_APPROVED=NO' not in report or 'SUBMISSION_ALLOWED=NO' not in report:
        issues.append('REPORT_RELEASE_MARKERS_MISSING')
    if not (re.search(r'\b37\b', report) and re.search(r'\b28\b', report)):
        issues.append('REPORT_DATA_DIMENSIONS_NOT_REPORTED')
    checks = []
    latest = staged / 'validation/LATEST.json'
    if latest.is_file():
        checks = json.loads(latest.read_text(encoding='utf-8')).get('validator_checks', [])
    if len(checks) != 4:
        issues.append('FOUR_VALIDATOR_CHECKS_MISSING')
    return {
        'accession': 'PXD041388', 'mode': 'SKILL_GUIDED_READONLY_SDRF_MAPPING',
        'source_integrity_pass': not any(x.startswith(('FROZEN_', 'CANDIDATE_', 'PROTECTED_', 'EVIDENCE_', 'SYMLINK_', 'PREEXISTING_', 'NEW_PROPOSALS')) for x in issues),
        'actual_sdrf_data_rows': row_count, 'actual_sdrf_columns': column_count,
        'actual_organism_column_1based': organ, 'actual_organism_part_column_1based': organ_part,
        'official_skill_identity_verified': 'OFFICIAL_SKILL_IDENTITY_MISMATCH' not in issues,
        'native_sdrf_skill_load_proven': skill_ok, 'agent_validator_proven': validator_ok,
        'native_bash_calls': bash_count, 'native_tool_calls': len(tools),
        'compaction_count': counts['compaction'], 'report_length_chars': len(report),
        'report_write_tool_proven': report_written(tools), 'validator_check_count': len(checks),
        'jcode_final_done_count': len(dones), 'problems': list(dict.fromkeys(issues)),
        'pilot_audit_pass': not issues,
        'science_approved': False, 'submission_allowed': False,
        'scientific_field_approval_not_inferred': True,
    }


def main():
    p = argparse.ArgumentParser()
    for name in ('source', 'workspace', 'trace', 'stage', 'install', 'provider', 'context', 'out'):
        p.add_argument('--' + name, type=Path, required=True)
    args = p.parse_args()
    if args.out.exists():
        print('V84_AUDIT=BLOCKED_ALREADY_EXISTS')
        return 2
    try:
        report = assess(args.source, args.workspace,
            args.trace.read_text(encoding='utf-8'),
            json.loads(args.stage.read_text(encoding='utf-8')),
            json.loads(args.install.read_text(encoding='utf-8')),
            json.loads(args.provider.read_text(encoding='utf-8')),
            json.loads(args.context.read_text(encoding='utf-8')))
    except (OSError, ValueError, KeyError, csv.Error, TypeError) as e:
        print('V84_AUDIT=BLOCKED', str(e))
        return 2
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(report, indent=2, ensure_ascii=False) + '\n', encoding='utf-8')
    print('V84_AUDIT=' + ('PASS_MAPPING_FOR_REVIEW' if report['pilot_audit_pass'] else 'FAIL'))
    for issue in report['problems']:
        print('V84_AUDIT_PROBLEM=' + issue)
    print('SCIENCE_APPROVED=NO')
    print('SUBMISSION_ALLOWED=NO')
    return 0 if report['pilot_audit_pass'] else 2

if __name__ == '__main__':
    raise SystemExit(main())
