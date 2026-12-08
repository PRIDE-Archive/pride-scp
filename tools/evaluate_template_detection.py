#!/usr/bin/env python3
"""Evaluate detector JSONL against BigBio SDRF template declarations."""
import argparse, json, re
from collections import Counter, defaultdict
from pathlib import Path

def truth(path):
    out=set()
    for f in path.glob('*.sdrf.tsv'):
        for line in f.read_text(errors='ignore').splitlines():
            if 'comment[sdrf template]' in line.lower():
                for x in re.findall(r'NT=([^;\t]+)', line, re.I): out.add(x)
    return out

def main():
    ap=argparse.ArgumentParser(); ap.add_argument('--predictions',required=True); ap.add_argument('--snapshot',default='/home/singjc/Documents/github/pride-scp/data/snapshot'); ap.add_argument('--datasets',default='/home/singjc/.jcode/scratch/sad/datasets'); args=ap.parse_args()
    pred={x['accession']:set(x['templates']) for x in map(json.loads,open(args.predictions))}
    rows=[]
    for acc,p in pred.items():
        if not (Path(args.snapshot)/'projects'/f'{acc}.json').exists(): continue
        t=truth(Path(args.datasets)/acc)
        if t: rows.append((acc,p,t))
    held=[r for r in rows if int(re.search(r'(\d+)$',r[0]).group(1))%2]
    names=sorted(set().union(*(r[2] for r in held)))
    print('held_out',len(held),'full_set_exact',sum(p==t for _,p,t in held)/len(held) if held else 0)
    print('template,precision,recall,f1,support')
    for n in names:
        tp=sum(n in p and n in t for _,p,t in held); fp=sum(n in p and n not in t for _,p,t in held); fn=sum(n not in p and n in t for _,p,t in held); pr=tp/(tp+fp) if tp+fp else 0; re_=tp/(tp+fn) if tp+fn else 0
        print(f'{n},{pr:.3f},{re_:.3f},{2*pr*re_/(pr+re_) if pr+re_ else 0:.3f},{tp+fn}')
    c=Counter((sorted(p-t),sorted(t-p)) for _,p,t in held if p!=t); print('top_confusions'); print(*c.most_common(10),sep='\n')
if __name__=='__main__': main()
