#!/usr/bin/env python3
"""Apply JCode-proposed row/column edits atomically, with exact source-quote provenance.

A deterministic file editor, *not* an agent/planner. No inference, no generation.
"""
import argparse
import csv
import json
import os
from pathlib import Path
import tempfile
from validate_workspace import read_tsv,validated_new_evidence,digest

FIELDS=('row_number','column_index','old_value','new_value','evidence_path','evidence_quote','note')
PROTECTED={'source name','assay name','comment[data file]','comment[file uri]'}


def apply(work,proposal):
    man=json.loads((work/'WORKSPACE_LOCK.json').read_text())
    for rel,h in man['immutable_files_sha256'].items():
        if not (work/rel).is_file() or digest(work/rel)!=h: raise ValueError('Tampered trusted file: '+rel)
    known,issues=validated_new_evidence(work)
    if issues:raise ValueError('; '.join(issues))
    for rel in man['immutable_files_sha256']:
        if rel.startswith('evidence/'):known[rel]=work/rel
    p=work/'candidate.sdrf.tsv'
    original_head,orig=read_tsv(work/'candidate.original.sdrf.tsv')
    head,rows=read_tsv(p)
    if head!=original_head or len(rows)!=len(orig):raise ValueError('Candidate header/cardinality mismatch')
    for ri,(baseline,current) in enumerate(zip(orig,rows)):
        for col in PROTECTED:
            idx=head.index(col)
            if baseline[idx]!=current[idx]:raise ValueError('Protected RAW/sample identity already changed')
    ledger=work/'change_ledger.tsv'
    with ledger.open(newline='',encoding='utf-8') as f:
        existing=list(csv.DictReader(f,delimiter='\t'))
    used={(int(r['row_number']),int(r['column_index'])) for r in existing}
    proposals=[]
    with proposal.open(newline='',encoding='utf-8') as f:
        reader=csv.DictReader(f,delimiter='\t')
        if reader.fieldnames!=list(FIELDS):raise ValueError('Proposal columns must exactly match change_ledger.tsv')
        for r in reader:proposals.append(r)
    if not proposals:raise ValueError('Proposal file is empty')
    seen=set()
    for r in proposals:
        ri=int(r['row_number']);ci=int(r['column_index']);key=(ri,ci)
        if key in seen or key in used:raise ValueError(f'Duplicate/pre-existing edit key {key}; never overwrite previous evidence')
        seen.add(key)
        if not (1<=ri<=len(rows) and 1<=ci<=len(head)):raise ValueError('Row or column out of range')
        if head[ci-1] in PROTECTED:raise ValueError('Cannot change protected identity: '+head[ci-1])
        if rows[ri-1][ci-1]!=r['old_value']:raise ValueError(f'Original value mismatch: {key}')
        if r['old_value']==r['new_value']:raise ValueError('No-op edits are not accepted')
        source=r['evidence_path'];quote=r['evidence_quote'].strip()
        if source not in known or not quote or quote.casefold() not in known[source].read_text(errors='replace').casefold():
            raise ValueError('Missing/unverified evidence quote for edit '+str(key))
        rows[ri-1][ci-1]=r['new_value']
    # Write both files in current workspace; failure prior to replace changes neither.
    staged_candidate=work/'candidate.pending.tsv'
    staged_ledger=work/'ledger.pending.tsv'
    with staged_candidate.open('w',encoding='utf-8',newline='') as f:
        csv.writer(f,delimiter='\t',lineterminator='\n').writerows([head,*rows])
    with staged_ledger.open('w',encoding='utf-8',newline='') as f:
        wr=csv.DictWriter(f,fieldnames=FIELDS,delimiter='\t',lineterminator='\n');wr.writeheader();wr.writerows(existing+proposals)
    # Existing candidate and ledger are backed up for recovery after abrupt interruption.
    (work/'reports'/'candidate.before_last_apply.tsv').write_bytes(p.read_bytes())
    (work/'reports'/'ledger.before_last_apply.tsv').write_bytes(ledger.read_bytes())
    os.replace(staged_candidate,p);os.replace(staged_ledger,ledger)
    return len(proposals)


def main():
    ap=argparse.ArgumentParser()
    ap.add_argument('--workspace',type=Path,default=Path.cwd())
    ap.add_argument('--proposals',type=Path,required=True)
    args=ap.parse_args()
    try:
        n=apply(args.workspace.resolve(),args.proposals.resolve())
        print(f'EVIDENCE_EDITS_APPLIED={n} SCIENCE_APPROVED=NO')
    except (ValueError,OSError,KeyError) as ex:
        print('EVIDENCE_EDITS_REJECTED='+str(ex))
        raise SystemExit(3)

if __name__=='__main__':main()
