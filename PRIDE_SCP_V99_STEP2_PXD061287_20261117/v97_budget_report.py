#!/usr/bin/env python3
"""v97 supplemental, read-only budget report. Does NOT replace or weaken the unchanged v88 audit.

The v88 audit counts every top-level `bash` tool_done, including calls the native pre_tool hook
BLOCKED before execution, and it flags any tool error. This report separates the two so a reviewer
can see whether the 12-call contract was enforced (executed <= 12) or breached (executed > 12).

Usage: v97_budget_report.py TRACE.ndjson [HOOK_COUNTER_FILE]  -> JSON on stdout; exit 0 within, 3 breached.
"""
import json
import sys

BLOCK = 'blocked by pre_tool hook'


def report(trace_text, hook_count=None):
    ev = [json.loads(l) for l in trace_text.splitlines() if l.strip()]
    done = [e for e in ev if e.get('type') == 'tool_done' and e.get('name') == 'bash']
    blocked = [e for e in done if e.get('error') and BLOCK in str(e.get('error'))]
    other_err = [e for e in done if e.get('error') and BLOCK not in str(e.get('error'))]
    executed = len(done) - len(blocked)
    r = {'bash_tool_done_total': len(done), 'bash_blocked_by_hook': len(blocked),
         'bash_executed': executed, 'bash_other_errors': len(other_err),
         'hook_counter': hook_count, 'budget': 12,
         'hook_counter_matches_executed': hook_count is None or hook_count == executed,
         'contract_enforced': executed <= 12 and (hook_count is None or hook_count == executed),
         'science_approved': False, 'submission_allowed': False}
    return r


if __name__ == '__main__':
    hc = None
    if len(sys.argv) > 2:
        try:
            hc = int(open(sys.argv[2]).read().strip())
        except (OSError, ValueError):
            hc = -1
    r = report(open(sys.argv[1]).read(), hc)
    print(json.dumps(r, indent=2))
    raise SystemExit(0 if r['contract_enforced'] else 3)
