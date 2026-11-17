#!/usr/bin/env python3
"""Independent SDRF, provenance and RAW-inventory validation gate for JCode workspaces.

No scientific conclusions are inferred from validator exit codes.
"""
import argparse
import csv
from collections import Counter
import hashlib
import importlib.metadata
import json
from pathlib import Path
import re
import subprocess
import sys
from datetime import datetime,timezone


def digest(path):
    h=hashlib.sha256()
    with path.open('rb') as f:
        for chunk in iter(lambda:f.read(1024*1024),b''):h.update(chunk)
    return h.hexdigest()


def verify_cache():
    if importlib.metadata.version('sdrf-pipelines')!='0.1.6':raise ValueError('Require sdrf-pipelines==0.1.6')
    from sdrf_pipelines.ols.ols import ONTOLOGY_FILES, ONTOLOGY_POOCH, ONTOLOGY_REGISTRY
    if ONTOLOGY_POOCH is None or len(ONTOLOGY_FILES)!=18 or set(ONTOLOGY_FILES)!=set(ONTOLOGY_REGISTRY):raise ValueError('Unexpected ontology registry')
    cache=Path(ONTOLOGY_POOCH.path)
    bad=[f for f in ONTOLOGY_FILES if not (cache/f).is_file() or digest(cache/f)!=ONTOLOGY_REGISTRY[f].removeprefix('sha256:')]
    if bad:raise ValueError('Incomplete/untrusted ontology cache: '+', '.join(bad))
    return str(cache)


def read_tsv(path):
    with path.open(newline='',encoding='utf-8-sig') as f:
        rows=list(csv.reader(f,delimiter='\t'))
    if not rows:raise ValueError('Empty SDRF')
    n=len(rows[0]);
    if any(len(row)!=n for row in rows):raise ValueError('Variable SDRF column count')
    return rows[0],rows[1:]


def validated_new_evidence(work):
    path=work/'evidence'/'new_manifest.tsv'
    out={}
    if not path.is_file():return out,['Missing new_manifest.tsv']
    errors=[]
    with path.open(newline='',encoding='utf-8') as f:
        for r in csv.DictReader(f,delimiter='\t'):
            rel=r.get('path','')
            if not re.fullmatch(r'evidence/new/[a-zA-Z0-9._-]+',rel):errors.append('Unsafe new evidence path: '+rel);continue
            p=work/rel
            if not p.is_file() or digest(p)!=r.get('sha256',''):errors.append('Incorrect new evidence checksum: '+rel);continue
            if not r.get('source_url','').startswith('https://') or not r.get('accessed_date',''):
                errors.append('Missing source URL/date: '+rel);continue
            out[rel]=p
    return out,errors


def evidence_checks(work,man):
    errors=[]
    for rel,expected in man['immutable_files_sha256'].items():
        p=work/rel
        if not p.is_file() or digest(p)!=expected:errors.append(f'SOURCE_TAMPER: {rel}')
    if errors:return errors
    header,old=read_tsv(work/'candidate.original.sdrf.tsv')
    new_header,new=read_tsv(work/'candidate.sdrf.tsv')
    if new_header!=header:errors.append('Header/column order changed without an approved mapping procedure')
    if len(new)!=len(old):errors.append('Acquisition cardinality changed')
    for field in ('source name','assay name','comment[data file]','comment[file uri]'):
        inds=[i for i,v in enumerate(header) if v==field]
        if len(inds)!=1:errors.append('Missing/ambiguous protected column: '+field);continue
        i=inds[0]
        if len(new)==len(old) and any(a[i]!=b[i] for a,b in zip(old,new)):
            errors.append('Protected identity or RAW mapping changed: '+field)
    if errors:return errors
    edits={(ri+1,ci+1):(a,b) for ri,(prev,cur) in enumerate(zip(old,new)) for ci,(a,b) in enumerate(zip(prev,cur)) if a!=b}
    registered,extra=validated_new_evidence(work)
    errors.extend(extra)
    for rel in man['immutable_files_sha256']:
        if rel.startswith('evidence/'):
            registered[rel]=work/rel
    ledger=work/'change_ledger.tsv'
    recorded=set()
    with ledger.open(newline='',encoding='utf-8') as f:
        for row in csv.DictReader(f,delimiter='\t'):
            try:key=(int(row['row_number']),int(row['column_index']))
            except (KeyError,ValueError):errors.append('Invalid ledger row or column');continue
            if key in recorded:errors.append(f'Duplicate ledger entry {key}');continue
            recorded.add(key)
            if key not in edits:errors.append(f'Ledger entry has no corresponding edit: {key}');continue
            prior,current=edits[key]
            if (row.get('old_value'),row.get('new_value'))!=(prior,current):errors.append(f'Ledger values mismatch: {key}')
            source=row.get('evidence_path','')
            quote=row.get('evidence_quote','').strip()
            if source not in registered:errors.append(f'Unregistered evidence path for {key}: {source}');continue
            if not quote or quote.casefold() not in registered[source].read_text(errors='replace').casefold():
                errors.append(f'Evidence quote cannot be located in source for {key}')
    for key in sorted(edits.keys()-recorded):errors.append(f'Undocumented edit: row={key[0]} column={key[1]}')
    return errors


def evaluate(work,validator,timeout,run_parsers=True):
    man=json.loads((work/'WORKSPACE_LOCK.json').read_text())
    errors=evidence_checks(work,man)
    result={'accession':man['accession'],'source_integrity_ok':not errors,'source_or_edit_errors':errors,
            'science_approved':False,'submission_allowed':False,'validator_checks':[]}
    if not errors and run_parsers:
        result['ontology_cache']=verify_cache()
        for template in ('base','single-cell'):
            for mode in ('structural','ontology'):
                cmd=[str(validator),'validate-sdrf','--sdrf_file',str(work/'candidate.sdrf.tsv')]
                if template=='single-cell':cmd+=['--template','single-cell']
                cmd+=['--skip-ontology' if mode=='structural' else '--use_ols_cache_only']
                try:
                    run=subprocess.run(cmd,text=True,capture_output=True,timeout=timeout,check=False)
                    rc=run.returncode;log=(run.stdout or '')+(run.stderr or '');state='COMPLETED'
                except subprocess.TimeoutExpired as exc:
                    rc=124;log=str(exc);state='TIMEOUT'
                name=f'{template}.{mode}.log'
                (work/'validation'/name).write_text(log)
                result['validator_checks'].append({'template':template,'mode':mode,'exit_code':rc,'state':state,'log':str(Path('validation')/name),
                    'warning_lines':sum(1 for ln in log.splitlines() if 'WARNING' in ln)})
    result['base_pass_both']=len([r for r in result['validator_checks'] if r['template']=='base' and r['exit_code']==0])==2
    result['single_cell_pass_both']=len([r for r in result['validator_checks'] if r['template']=='single-cell' and r['exit_code']==0])==2
    result['candidate_sha256']=digest(work/'candidate.sdrf.tsv')
    result['timestamp_utc']=datetime.now(timezone.utc).isoformat()
    (work/'validation'/'LATEST.json').write_text(json.dumps(result,indent=2,sort_keys=True)+'\n')
    return result


def main():
    ap=argparse.ArgumentParser()
    ap.add_argument('--workspace',type=Path,default=Path.cwd())
    ap.add_argument('--validator',type=Path,default=Path.home()/'.venvs/pride-scp-sdrf-016/bin/parse_sdrf')
    ap.add_argument('--timeout',type=int,default=240)
    ap.add_argument('--provenance-only',action='store_true')
    args=ap.parse_args()
    work=args.workspace.resolve()
    if not (work/'WORKSPACE_LOCK.json').is_file():raise SystemExit('Not a valid prepared JCode workspace')
    res=evaluate(work,args.validator,args.timeout,not args.provenance_only)
    print('GATE_SUMMARY='+json.dumps({k:v for k,v in res.items() if k in ('accession','source_integrity_ok','source_or_edit_errors','base_pass_both','single_cell_pass_both','science_approved','submission_allowed')}))
    print('VALIDATION_REPORT='+str(work/'validation'/'LATEST.json'))
    if not res['source_integrity_ok']:raise SystemExit(3)
    if not args.provenance_only and not res['base_pass_both']:raise SystemExit(4)

if __name__=='__main__':main()
