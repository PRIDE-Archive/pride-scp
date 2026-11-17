#!/bin/sh
# PRIDE-SCP v97d native pre_tool gate for jcode v0.99.0 (crates/jcode-base/src/hooks.rs).
# Exit 0 allows. Exit 2 blocks and stderr goes to the model. Other outcomes FAIL OPEN in jcode,
# so the unchanged post-run audits stay authoritative.
# 1. bash: enforces the EXISTING 12-call contract (no policy change).
# 2. write/edit/multiedit/apply_patch: only reports/V88_SINGLE_EDIT_OUTCOME.md and proposals.tsv,
#    the two files the v88 task already says are the ONLY permitted outputs (no policy change).
#    It also blocks bash commands that redirect into the legacy v36 reports.
# Env: PRIDE_BASH_BUDGET_FILE, PRIDE_BASH_BUDGET (default 12). Tool input JSON is on stdin.
# ponytail: allow-list by basename suffix; enough for two fixed outputs. Paths come from
# tool_target_paths.py (target fields only), so report content that cites evidence/ is not matched.
t=$JCODE_HOOK_TOOL_NAME
here=$(dirname "$0")
case $t in
  write|edit|multiedit|apply_patch|Write|Edit)
    paths=$(python3 "$here/tool_target_paths.py")
    if [ -z "$paths" ]; then
        echo "Write blocked: no target path found. Write only reports/V88_SINGLE_EDIT_OUTCOME.md." >&2
        exit 2
    fi
    echo "$paths" | while IFS= read -r p; do
        case $p in
          reports/V88_SINGLE_EDIT_OUTCOME.md|*/reports/V88_SINGLE_EDIT_OUTCOME.md|proposals.tsv|*/workspace/proposals.tsv|./proposals.tsv) ;;
          *) echo "Write blocked for '$p': this pilot may only write reports/V88_SINGLE_EDIT_OUTCOME.md (and proposals.tsv for one guarded edit)." >&2; exit 2 ;;
        esac
    done || exit 2
    exit 0 ;;
  websearch|webfetch|open|browser|WebSearch|WebFetch)
    echo "Blocked: web and browser tools are not permitted in this offline pilot (no internet). Use only files in evidence/." >&2
    exit 2 ;;
  bash) ;;
  *) exit 0 ;;
esac
input=$(cat)
# v98d: enforce the EXISTING v88 rule "run guard_one_proposal.py and get PASS before apply_evidence_edits.py"
# (9b job 32113633 ran the editor with an unguarded proposals.tsv). The guard is read-only. Not counted as bash.
case $input in
  *apply_evidence_edits*)
    g=$(cd "${JCODE_HOOK_CWD:-.}" && timeout 8 python3 guard_one_proposal.py --workspace . --proposals proposals.tsv 2>&1 | head -n 1)
    case $g in
      V88_ONE_PROPOSAL_PREFLIGHT=PASS) ;;
      *) echo "Editor blocked: apply_evidence_edits.py may run only after guard_one_proposal.py passes (guard says: ${g:-no output}). Do not run the editor or its --help; read its source with the read tool. If no row-specific evidence exists, abstain and delete nothing." >&2; exit 2 ;;
    esac ;;
esac
case $input in
  *JCODE_OUTCOME.md*|*UNRESOLVED.md*)
    case $input in *'>'*|*tee*) echo "Bash blocked: do not write legacy v36 reports. Use the write tool for reports/V88_SINGLE_EDIT_OUTCOME.md." >&2; exit 2 ;; esac ;;
esac
f=$PRIDE_BASH_BUDGET_FILE
max=${PRIDE_BASH_BUDGET:-12}
if [ -z "$f" ]; then
    echo 'PRIDE bash budget hook misconfigured; bash blocked (fail closed).' >&2
    exit 2
fi
i=0
until mkdir "$f.lock" 2>/dev/null; do
    i=$((i + 1))
    if [ "$i" -gt 40 ]; then echo 'PRIDE bash budget lock timeout; bash blocked.' >&2; exit 2; fi
    sleep 0.1
done
n=$(cat "$f" 2>/dev/null || echo 0)
case $n in ''|*[!0-9]*) n=$max ;; esac
if [ "$n" -ge "$max" ]; then
    rmdir "$f.lock"
    echo "Native bash budget exhausted ($n/$max). Do not retry bash. Use the read tool to inspect files and the write tool for reports/V88_SINGLE_EDIT_OUTCOME.md." >&2
    exit 2
fi
echo $((n + 1)) > "$f"
rmdir "$f.lock"
exit 0
