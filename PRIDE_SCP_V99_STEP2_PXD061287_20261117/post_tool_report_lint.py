#!/usr/bin/env python3
"""PRIDE-SCP v97d native post_tool_feedback linter (jcode v0.99.0 hooks.rs run_post_tool_feedback).

jcode appends this script's stdout to the tool result the model sees. Read-only: it never edits files.
After a successful write/edit to reports/V88_SINGLE_EDIT_OUTCOME.md it prints the exact markers that
the unchanged v88 audit requires and that are missing. It prints nothing when the report is complete,
so it never adds noise. It does not judge science.
"""
import json
import os
import sys
from pathlib import Path

REPORT = 'reports/V88_SINGLE_EDIT_OUTCOME.md'
MARKERS = ('SCIENCE_APPROVED=NO', 'SUBMISSION_ALLOWED=NO', 'candidate.original.sdrf.tsv', 'evidence/projects.json')


def main():
    if os.environ.get('JCODE_HOOK_TOOL_NAME') not in ('write', 'edit', 'multiedit', 'apply_patch', 'bash'):
        return
    raw = sys.stdin.read()
    if REPORT not in raw:
        return
    cwd = os.environ.get('JCODE_HOOK_CWD') or os.getcwd()
    p = Path(cwd) / REPORT
    text = p.read_text(encoding='utf-8', errors='replace') if p.is_file() else ''
    missing = [m for m in MARKERS if m not in text]
    if len(text.strip()) < 300:
        missing.append('at least 300 characters')
    if ('EDIT_APPLIED=YES' in text) == ('EDIT_APPLIED=NO' in text):
        missing.append('exactly one of EDIT_APPLIED=NO or EDIT_APPLIED=YES')
    if 'EDIT_APPLIED=NO' in text and 'ABSTAIN' not in text.upper():
        missing.append('the word ABSTAIN')
    if missing:
        print('PRIDE report check: reports/V88_SINGLE_EDIT_OUTCOME.md is missing these exact, case-sensitive strings: '
              + '; '.join(missing) + '. Rewrite the file with the write tool so it contains them.')
    else:
        print('PRIDE report check: required markers present.')


if __name__ == '__main__':
    try:
        main()
    except Exception:  # feedback hook must never break the tool call
        pass
