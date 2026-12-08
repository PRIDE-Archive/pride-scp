#!/usr/bin/env python3
"""Evaluate detector JSONL against BigBio SDRF template declarations."""
import argparse, csv, json, re
from collections import Counter, defaultdict
from pathlib import Path

def ground_truth(root):
    out = defaultdict(set)
    for f in root.glob('**/*.sdrf.tsv'):
        with f.open(errors='ignore', newline='') as h:
            rows = list(csv.reader(h, delimiter='\t'))
        if not rows: continue
        header = [x.strip().lower() for x in rows[0]]
        ti = [i for i, x in enumerate(header) if x == 'comment[sdrf template]']
        ai = [i for i, x in enumerate(header) if x == 'comment[proteomexchange accession number]']
        for row in rows[1:]:
            accs = set(re.findall(r'PXD\d+', '\t'.join(row), re.I))
            if ai and len(row) > ai[0]: accs.update(re.findall(r'PXD\d+', row[ai[0]], re.I))
            vals = [row[i] for i in ti if len(row) > i]
            for acc in accs:
                for value in vals: out[acc.upper()].update(re.findall(r'NT=([^;\t]+)', value, re.I))
    return out

def main():
    ap = argparse.ArgumentParser(); ap.add_argument('--predictions', required=True); ap.add_argument('--snapshot', default='/home/singjc/Documents/github/pride-scp/data/snapshot'); ap.add_argument('--datasets', default='/home/singjc/.jcode/scratch/sad/datasets'); args = ap.parse_args()
    pred = {x['accession'].upper(): set(x['templates']) for x in map(json.loads, open(args.predictions))}
    truth = ground_truth(Path(args.datasets)); rows = [(a, p, truth[a]) for a, p in pred.items() if (Path(args.snapshot)/'projects'/f'{a}.json').exists() and a in truth and truth[a]]
    held = [r for r in rows if int(re.search(r'(\d+)$', r[0]).group(1)) % 2]
    names = sorted(set().union(*(r[2] for r in held))) if held else []
    print('matched', len(rows), 'held_out', len(held), 'full_set_exact', f'{sum(p == t for _, p, t in held) / len(held):.4f}' if held else '0')
    print('template,precision,recall,f1,support')
    for n in names:
        tp=sum(n in p and n in t for _,p,t in held); fp=sum(n in p and n not in t for _,p,t in held); fn=sum(n not in p and n in t for _,p,t in held); precision=tp/(tp+fp) if tp+fp else 0; recall=tp/(tp+fn) if tp+fn else 0; f1=2*precision*recall/(precision+recall) if precision+recall else 0
        print(f'{n},{precision:.3f},{recall:.3f},{f1:.3f},{tp+fn}')
    print('top_confusions')
    for item,count in Counter((tuple(sorted(p-t)),tuple(sorted(t-p))) for _,p,t in held if p!=t).most_common(10): print(count,item)
if __name__ == '__main__': main()
