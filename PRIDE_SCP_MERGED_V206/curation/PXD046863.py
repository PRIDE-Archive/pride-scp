#!/usr/bin/env python3
"""Separate PXD046863 bulk and spectral-library acquisitions from fibres."""
import csv,sys,re

def main(src,dst):
 with open(src,encoding='utf-8-sig',newline='') as f: rows=list(csv.DictReader(f,delimiter='\t')); fields=list(rows[0])
 for r in rows:
  fn=r.get('comment[data file]','')+' '+r.get('comment[file uri]','')
  # PRIDE PXD046863 archive names identify raw_bulk_muscle_disease.zip and raw_library.zip; reviewer finding identifies six bulk and 96 DDA library rows.
  bulk='raw_bulk_muscle_disease.zip' in fn or re.search(r'(^|[_/])bulk([_./]|$)',fn,re.I)
  lib='raw_library.zip' in fn or re.search(r'[_]DDA[_].*[_]Lib[_]Fr',fn,re.I)
  if bulk:
   r['characteristics[sample type]']='bulk control'; r['characteristics[cells per well]']='not applicable'; r['characteristics[single cell isolation protocol]']='not applicable'; r['characteristics[cell identifier]']='not applicable'; r['characteristics[individual]']='not available'; r['characteristics[disease]']='not available'
  elif lib:
   r['characteristics[sample type]']='pooled'; r['characteristics[cells per well]']='not applicable'; r['characteristics[single cell isolation protocol]']='not applicable'; r['characteristics[cell identifier]']='not applicable'; r['characteristics[individual]']='not available'; r['comment[proteomics data acquisition method]']='NT=data-dependent acquisition;AC=PRIDE:0000627'
 with open(dst,'w',encoding='utf-8',newline='') as f: w=csv.DictWriter(f,fieldnames=fields,delimiter='\t',lineterminator='\n'); w.writeheader(); w.writerows(rows)
if __name__=='__main__': main(sys.argv[1],sys.argv[2])
