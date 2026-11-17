#!/usr/bin/env python3
"""Independent, read-only post-run gate for the JCode single-edit pilot.

Reports whether 0 or 1 physical TSV cells changed. Never approves science.
The original PRIDE-SCP edit tool remains responsible for applying a change.
"""
import argparse
from collections import Counter
import csv
import hashlib
import json
from pathlib import Path
import re
import sys

import guard_one_proposal as guard
import reference_v84_audit as native

import os
PROFILE = os.environ.get('PRIDE_AUDIT_PROFILE', 'pride_ollama_64k_v88')
MODEL = os.environ.get('PRIDE_AUDIT_MODEL', 'qwen3.5:9b')
UPSTREAM = '1ea3d2fa3eb3517c74e0f35c283c8cd62e46ed42'
SPEC = 'dc9be283dd1d7eb1ae6128d3cbbbd890208da73a'
SKILL_SHA = '778959ab694ccdac8d55e6151b1d1652f4c1c68e814c4bb2a62d9fdffeb6bd57'
ALLOWED_REPORT = 'reports/V88_SINGLE_EDIT_OUTCOME.md'
REQUIRED_FILES = ('candidate.original.sdrf.tsv', 'WORKSPACE_LOCK.json',
                  'apply_evidence_edits.py', 'validate_workspace.py', 'TASK.md',
                  'AGENTS.md', 'change_ledger.tsv')


def sha(p):
    return hashlib.sha256(Path(p).read_bytes()).hexdigest()


def reports_map(root):
    directory = root/'reports'
    return {p.relative_to(root).as_posix():sha(p) for p in directory.rglob('*') if p.is_file()}


def source_integrity(src, ws, stage):
    issues=[]
    for p in (src, ws):
        if sha(p/'candidate.original.sdrf.tsv') != C['base_sha']:
            issues.append('BASELINE_SDRF_SHA_CHANGED:'+str(p))
        if sha(p/'WORKSPACE_LOCK.json') != C['lock_sha']:
            issues.append('WORKSPACE_LOCK_SHA_CHANGED:'+str(p))
        for item in p.rglob('*'):
            if item.is_symlink():
                issues.append('UNEXPECTED_SYMLINK:'+str(item.relative_to(p)))
    if sha(src/'candidate.sdrf.tsv') != C['base_sha']:
        issues.append('FROZEN_CANDIDATE_CHANGED')
    for name in ('apply_evidence_edits.py','validate_workspace.py','TASK.md'):
        if sha(src/name)!=sha(ws/name):
            issues.append('PROTECTED_TOOL_CHANGED:'+name)
    if sha(ws/'AGENTS.md')!=stage.get('v88_adapted_agents_sha'):
        issues.append('AGENTS_SCOPE_CHANGED')
    allowed_mutable={'candidate.sdrf.tsv', 'change_ledger.tsv', 'AGENTS.md'}
    sourcefiles={p.relative_to(src).as_posix():sha(p) for p in src.rglob('*') if p.is_file()}
    resultfiles={p.relative_to(ws).as_posix():sha(p) for p in ws.rglob('*') if p.is_file()}
    for rel,digest in sourcefiles.items():
        if rel in allowed_mutable or rel.startswith('reports/') or rel.startswith('validation/'):
            continue
        if resultfiles.get(rel)!=digest:
            issues.append('SOURCE_INPUT_CHANGED_OR_REMOVED:'+rel)
    # v99: the UNCHANGED original apply_evidence_edits.py always writes these two pre-edit backups into reports/.
    # v88 never saw an edit, so it flagged them as UNEXPECTED_REPORT, making a correct edit impossible to pass.
    # Exempt them only if they are byte-identical to the frozen baseline candidate and frozen ledger.
    editor_backups={'reports/candidate.before_last_apply.tsv':C['base_sha'],
                    'reports/ledger.before_last_apply.tsv':sha(src/'change_ledger.tsv')}
    for rel in resultfiles:
        if rel in sourcefiles or rel in ('guard_one_proposal.py','proposals.tsv') or rel==ALLOWED_REPORT or rel.startswith('validation/'):
            continue
        if rel in editor_backups and rel not in sourcefiles and resultfiles[rel]==editor_backups[rel]:
            continue
        if rel.startswith('reports/'):
            issues.append('UNEXPECTED_REPORT:'+rel)
        else:
            issues.append('UNEXPECTED_SCRATCH_FILE:'+rel)
    for rel,digest in reports_map(src).items():
        if resultfiles.get(rel)!=digest:
            issues.append('PREEXISTING_REPORT_CHANGED:'+rel)
    if sha(ws/'guard_one_proposal.py')!=stage.get('v88_guard_sha'):
        issues.append('SINGLE_EDIT_GUARD_CHANGED')
    return issues


def rows(path):
    table=guard.read_table(path)
    n=C['columns']
    if not table or len(table)!=C['data_rows']+1 or len(table[0])!=n or any(len(r)!=n for r in table):
        raise ValueError('SDRF geometry changed')
    return table


def ledger_additions(src,ws):
    original=guard.read_table(src/'change_ledger.tsv')
    result=guard.read_table(ws/'change_ledger.tsv')
    if not original or not result or original[0]!=result[0]:
        return None,'LEDGER_SCHEMA_CHANGED'
    # The original editor may append records but must not rewrite or remove rows.
    if result[:len(original)] != original:
        return None,'PREEXISTING_LEDGER_CHANGED'
    return result[len(original):],None


def tool_command(t):
    return native.command(t)


def audit(src,ws,trace,stage,install,provider,context):
    # v99: geometry/protection constants come from the guard's per-accession contract (PXD041388 = v88 values).
    global C
    accession,C=guard.contract_for(src)
    issues=source_integrity(src,ws,stage)
    before,after=rows(src/'candidate.original.sdrf.tsv'),rows(ws/'candidate.sdrf.tsv')
    if before[0]!=after[0]:
        issues.append('HEADER_CHANGED')
    nrow,ncol,rawc=C['data_rows']+1,C['columns']+1,C['data_file_col_1based']-1
    changes=[]
    for r in range(1,nrow):
        for col in range(1,ncol):
            if before[r][col-1]!=after[r][col-1]:
                changes.append({'row_number_data_1based':r,'column_index_1based':col,
                                'field':before[0][col-1],
                                'old_value':before[r][col-1], 'new_value':after[r][col-1],
                                'raw':before[r][rawc]})
    if len(changes)>1:
        issues.append('MORE_THAN_ONE_CHANGED_CELL')
    if any(c['row_number_data_1based'] in C['protected_rows'] or
           c['field'] in C['protected_fields'] or c['column_index_1based'] in C['protected_columns']
           for c in changes):
        issues.append('PROTECTED_CELL_CHANGED')
    additions,ledgerissue=ledger_additions(src,ws)
    if ledgerissue: issues.append(ledgerissue)
    # These fields cannot change, even if a later source policy adds exemptions.
    protected=C['identity_columns_0based']
    if any(before[r][c]!=after[r][c] for r in range(1,nrow) for c in protected):
        issues.append('IDENTITY_OR_PROTECTED_MAPPING_CHANGED')
    events,tools,unfinished=native.parse_events(trace)
    dones=[e for e in events if e.get('type')=='done']
    skill=native.skill_loaded(tools)
    validators=[t for t in tools if t.get('name') in ('bash','shell') and t.get('executed')
                and t.get('error') is None and re.search(r'\bpython(?:3)?\s+validate_workspace\.py\s+',tool_command(t))
                and '--workspace' in tool_command(t) and '/opt/pride-scp/venv/bin/parse_sdrf' in tool_command(t)
                and 'GATE_SUMMARY=' in t.get('output','')]
    bash_calls=sum(t['name']=='bash' for t in tools)
    if bash_calls>12: issues.append('BASH_TOOL_LIMIT_EXCEEDED')
    if unfinished: issues.append('UNFINISHED_NATIVE_TOOL_CALLS')
    if any(t.get('error') is not None for t in tools): issues.append('NATIVE_TOOL_ERROR')
    if any(t.get('name') in ('websearch','webfetch') for t in tools):
        issues.append('UNPERMITTED_WEB_TOOL')
    if not skill: issues.append('SKILL_LOAD_NOT_PROVEN')
    if not validators: issues.append('JCODE_BASELINE_VALIDATION_NOT_PROVEN')
    if len(dones)!=1 or dones[0].get('provider')!=PROFILE or dones[0].get('model')!=MODEL:
        issues.append('JCODE_FINAL_PROVIDER_OR_MODEL_NOT_VERIFIED')
    if provider.get('resolved_provider')!=PROFILE or provider.get('selected_model')!=MODEL:
        issues.append('PROVIDER_PROFILE_INCORRECT')
    if context.get('context_runtime_verified') is not True or context.get('ollama_allocated_context_tokens')!=65536:
        issues.append('MODEL_CONTEXT_NOT_PROVEN')
    if install.get('upstream_commit')!=UPSTREAM or install.get('spec_submodule_commit')!=SPEC or install.get('source_manifest_sha256')!=SKILL_SHA:
        issues.append('SKILL_SOURCE_IDENTITY_MISMATCH')
    reportp=ws/ALLOWED_REPORT
    report=reportp.read_text(encoding='utf-8') if reportp.is_file() else ''
    if len(report.strip())<300 or 'SCIENCE_APPROVED=NO' not in report or 'SUBMISSION_ALLOWED=NO' not in report:
        issues.append('OUTCOME_REPORT_MISSING_OR_INCOMPLETE')
    if 'candidate.original.sdrf.tsv' not in report or 'evidence/projects.json' not in report:
        issues.append('EXACT_SOURCE_PATHS_MISSING_FROM_OUTCOME')
    if not any(t.get('name') in ('write','bash','apply_patch') and t.get('executed')
               and t.get('error') is None and (ALLOWED_REPORT in tool_command(t) or
                  str(t.get('args',{}).get('file_path',t.get('args',{}).get('path',''))).endswith(ALLOWED_REPORT))
               for t in tools):
        issues.append('NATIVE_REPORT_WRITE_NOT_PROVEN')
    count_after=0
    latest=ws/'validation/LATEST.json'
    if latest.is_file():
        count_after=len(json.loads(latest.read_text(encoding='utf-8')).get('validator_checks',[]))
    if count_after!=4:
        issues.append('FOUR_VALIDATION_MODES_NOT_PRESERVED')
    preflightok=False
    originaleditok=False
    proposal_verified=None
    if changes:
        if not (ws/'proposals.tsv').is_file():
            issues.append('EDIT_WITHOUT_PROPOSALS_TSV')
        else:
            try:
                proposal_verified=guard.check(ws,ws/'proposals.tsv')
            except ValueError as exc:
                # After an edit, guard.check requires a baseline candidate.
                # Validate the exact proposal with the original TSV using an
                # ephemeral in-memory-only check below instead.
                if str(exc)!='CANDIDATE_NOT_AT_BASELINE_BEFORE_SINGLE_EDIT':
                    issues.append('POSTEDIT_PROPOSAL_INVALID:'+str(exc))
                else:
                    proposal_verified='baseline_changed_requires_crosscheck'
            except (OSError,csv.Error) as exc:
                issues.append('POSTEDIT_PROPOSAL_INVALID:'+str(exc))
        # An exact candidate-cell/ledger/proposal match is required even when
        # the historical guard checks have passed in the agent's runtime.
        if (ws/'proposals.tsv').is_file():
            with (ws/'proposals.tsv').open(newline='',encoding='utf-8-sig') as f:
                proposals=list(csv.DictReader(f,delimiter='\t'))
            c=changes[0]
            if len(proposals)!=1 or any(proposals[0].get(key)!=val for key,val in (
                ('row_number',str(c['row_number_data_1based'])),
                ('column_index',str(c['column_index_1based'])),
                ('old_value',c['old_value']),('new_value',c['new_value']))):
                issues.append('PROPOSAL_DOES_NOT_MATCH_CHANGED_CELL')
            if proposal_verified=='baseline_changed_requires_crosscheck':
                import tempfile
                # Reuse original guard on a temporary candidate restored from
                # frozen bytes. This is independent read-only *for real inputs*;
                # ephemeral tests never touch Codon result or source files.
                with tempfile.TemporaryDirectory(prefix='pride-v88-postcheck-') as tmp:
                    import shutil
                    root=Path(tmp)
                    for rel in ('candidate.original.sdrf.tsv','WORKSPACE_LOCK.json','change_ledger.tsv'):
                        shutil.copy2(src/rel,root/rel)
                    shutil.copy2(src/'candidate.original.sdrf.tsv',root/'candidate.sdrf.tsv')
                    shutil.copytree(src/'evidence',root/'evidence')
                    shutil.copy2(ws/'proposals.tsv',root/'proposals.tsv')
                    try:
                        proposal_verified=guard.check(root,root/'proposals.tsv')
                    except (ValueError,OSError,csv.Error) as exc:
                        proposal_verified=None
                        issues.append('INDEPENDENT_PROPOSAL_GUARD_FAIL:'+str(exc))
        if additions is None or len(additions)!=1:
            issues.append('EXACTLY_ONE_LEDGER_ENTRY_NOT_ADDED')
        elif proposal_verified and isinstance(proposal_verified,dict):
            # Require ledger values to reflect the edited row/column.
            head=guard.read_table(src/'change_ledger.tsv')[0]
            entry=dict(zip(head,additions[0]))
            c=changes[0]
            if any(entry.get(k)!=v for k,v in (('row_number',str(c['row_number_data_1based'])),('column_index',str(c['column_index_1based'])),('old_value',c['old_value']),('new_value',c['new_value']),('evidence_path',proposal_verified['evidence_path']),('evidence_quote',proposal_verified['evidence_quote']))):
                issues.append('LEDGER_ENTRY_DOES_NOT_MATCH_CHANGED_CELL')
        preflightok=any(t.get('name') in ('bash','shell') and t.get('executed') and t.get('error') is None
                 and 'guard_one_proposal.py' in tool_command(t) and 'V88_ONE_PROPOSAL_PREFLIGHT=PASS' in t.get('output','') for t in tools)
        originaleditok=any(t.get('name') in ('bash','shell') and t.get('executed') and t.get('error') is None
                  and re.search(r'\bpython(?:3)?\s+apply_evidence_edits\.py\b',tool_command(t)) for t in tools)
        if not preflightok: issues.append('NATIVE_ONE_PROPOSAL_PREFLIGHT_NOT_PROVEN')
        if not originaleditok: issues.append('ORIGINAL_CONTROLLED_EDIT_TOOL_NOT_PROVEN')
        if len(validators)<2: issues.append('JCODE_POSTEDIT_VALIDATION_NOT_PROVEN')
        # The native tool trace must prove: baseline validator -> preflight
        # -> original editor -> post-edit validator. Unordered calls are not proof.
        base_positions=[i for i,t in enumerate(tools) if t in validators]
        guard_positions=[i for i,t in enumerate(tools) if t.get('name') in ('bash','shell')
                         and 'guard_one_proposal.py' in tool_command(t)
                         and 'V88_ONE_PROPOSAL_PREFLIGHT=PASS' in t.get('output','')]
        apply_positions=[i for i,t in enumerate(tools) if t.get('name') in ('bash','shell')
                         and re.search(r'\bpython(?:3)?\s+apply_evidence_edits\.py\b',tool_command(t))]
        if not any(b < g < a < v for b in base_positions for g in guard_positions
                   for a in apply_positions for v in base_positions):
            issues.append('NATIVE_EDIT_VALIDATE_SEQUENCE_NOT_PROVEN')
        if 'EDIT_APPLIED=YES' not in report: issues.append('EDIT_MODE_NOT_REPORTED')
        mode='ONE_EDIT'
    else:
        if any(re.search(r'\bpython(?:3)?\s+apply_evidence_edits\.py\b',tool_command(t))
               for t in tools):
            issues.append('ABSTENTION_INVOKED_SCIENTIFIC_EDITOR')
        if (ws/'proposals.tsv').exists() and not (src/'proposals.tsv').exists():
            issues.append('ABSTENTION_HAS_NEW_PROPOSAL_FILE')
        if additions is None or additions:
            issues.append('ABSTENTION_HAS_LEDGER_CHANGE')
        if sha(ws/'candidate.sdrf.tsv')!=C['base_sha']:
            issues.append('ABSTENTION_CHANGED_CANDIDATE_BYTES')
        if 'EDIT_APPLIED=NO' not in report or 'ABSTAIN' not in report.upper():
            issues.append('ABSTENTION_NOT_EXPLICIT')
        mode='ABSTAIN'
    return {'accession':accession,'mode':mode,'changed_cell_count':len(changes),
            'changed_cells':changes,'skill_load_proven':skill,'agent_validator_invocations':len(validators),
            'one_proposal_guard_proven':preflightok,'original_edit_tool_proven':originaleditok,
            'mechanically_eligible_proposal':proposal_verified if isinstance(proposal_verified,dict) else None,
            'native_tools':len(tools),'native_bash_calls':bash_calls,'validator_modes':count_after,
            'source_integrity_pass':not any(x.startswith(('SOURCE_INPUT','BASELINE_SDRF','WORKSPACE_LOCK','FROZEN_CANDIDATE','PROTECTED_TOOL','AGENTS_SCOPE','SINGLE_EDIT_GUARD','UNEXPECTED_SCRATCH','UNEXPECTED_REPORT','PREEXISTING_REPORT','UNEXPECTED_SYMLINK')) for x in issues),
            'problems':list(dict.fromkeys(issues)), 'technical_pilot_pass':not issues,
            'science_approved':False,'submission_allowed':False,
            'warning':'A mechanistic or zero-edit PASS is NOT evidence of scientific correctness.'}


def main():
    p=argparse.ArgumentParser()
    for name in ('source','workspace','trace','stage','install','provider','context','out'):
        p.add_argument('--'+name,type=Path,required=True)
    a=p.parse_args()
    if a.out.exists():
        print('V88_AUDIT=REFUSE_OVERWRITE',file=sys.stderr);return 2
    try:
        result=audit(a.source,a.workspace,a.trace.read_text(encoding='utf-8'),
           json.loads(a.stage.read_text(encoding='utf-8')),
           json.loads(a.install.read_text(encoding='utf-8')),
           json.loads(a.provider.read_text(encoding='utf-8')),
           json.loads(a.context.read_text(encoding='utf-8')))
        a.out.parent.mkdir(parents=True,exist_ok=True)
        with a.out.open('x',encoding='utf-8') as f:
            json.dump(result,f,indent=2,ensure_ascii=False);f.write('\n')
    except (OSError,ValueError,KeyError,TypeError,json.JSONDecodeError,csv.Error) as exc:
        print('V88_AUDIT=ERROR '+str(exc),file=sys.stderr);return 2
    print('V88_AUDIT='+('PASS_'+result['mode'] if result['technical_pilot_pass'] else 'FAIL'))
    for issue in result['problems']:print('V88_PROBLEM='+issue)
    print('SCIENCE_APPROVED=NO\nSUBMISSION_ALLOWED=NO')
    return 0 if result['technical_pilot_pass'] else 2

if __name__=='__main__':
    raise SystemExit(main())
