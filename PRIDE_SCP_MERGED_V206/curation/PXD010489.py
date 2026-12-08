#!/usr/bin/env python3
"""Curate PXD010489 patient and COX design without changing row count."""
import csv, re, sys

def main(src, dst):
    with open(src, encoding='utf-8-sig', newline='') as f: rows=list(csv.DictReader(f, delimiter='\t')); fields=list(rows[0])
    extra='factor value[COX status]'
    if extra not in fields: fields.append(extra)
    for r in rows:
        fn=r.get('comment[data file]','') + ' ' + r.get('comment[file uri]','')
        # Cell Reports 2019, DOI 10.1016/j.celrep.2019.11.055, Results/Methods: paired COX-positive and COX-negative fibres from each CPEO patient.
        m=re.search(r'_P([123])_', fn, re.I)
        if m: r['characteristics[individual]']='patient P'+m.group(1)
        # Same DOI, abstract and Methods: PLUS/MIN denotes COX-positive/COX-negative histochemical fibre status.
        if re.search(r'(?:PLUS|plus)', fn): status='COX-positive'
        elif re.search(r'(?:MIN|min)', fn): status='COX-negative'
        else: status='not available'
        r['factor value[COX status]']=status
        if 'LibTM_F' in fn or 'LibMyob_F' in fn:
            # PRIDE PXD010489 filename metadata and DOI 10.1016/j.celrep.2019.11.055 Methods: library fractions are pooled reference material, not biological fibres.
            r['characteristics[sample type]']='pooled'
            r['characteristics[cells per well]']='not applicable'
            r['characteristics[single cell isolation protocol]']='not applicable'
            r['characteristics[cell identifier]']='not applicable'
            r['characteristics[individual]']='not available'
            r['factor value[COX status]']='not available'
            r['comment[proteomics data acquisition method]']='NT=data-dependent acquisition;AC=PRIDE:0000627'
        else:
            r['characteristics[sample type]']='single cell'
            r['characteristics[cells per well]']='1'
    with open(dst,'w',encoding='utf-8',newline='') as f:
        w=csv.DictWriter(f,fieldnames=fields,delimiter='\t',lineterminator='\n'); w.writeheader(); w.writerows(rows)
if __name__=='__main__': main(sys.argv[1],sys.argv[2])
