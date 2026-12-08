#!/usr/bin/env python3
"""Curate PXD025634 cell identity and Database spectral-library runs."""
import csv,re,sys

def main(src,dst):
 with open(src,encoding='utf-8-sig',newline='') as f: rows=list(csv.DictReader(f,delimiter='\t')); fields=list(rows[0])
 for r in rows:
  fn=r.get('comment[data file]','')+' '+r.get('comment[file uri]','')
  # DOI 10.1021/acs.analchem.0c05209, Supporting Information: Database_ files are DDA spectral-library fraction acquisitions.
  lib='Database_' in fn
  if lib:
   r['characteristics[sample type]']='pooled'; r['characteristics[cells per well]']='not applicable'; r['characteristics[single cell isolation protocol]']='not applicable'; r['characteristics[cell identifier]']='not applicable'; r['characteristics[individual]']='not available'; r['comment[proteomics data acquisition method]']='NT=data-dependent acquisition;AC=PRIDE:0000627'
  else:
   # PRIDE filename metadata and DOI 10.1021/acs.analchem.0c05209, cell culture description identify HeLa and mouse HT22 lines.
   if re.search(r'HT22',fn,re.I): r['characteristics[organism part]']='hippocampus'; r['characteristics[cell type]']='HT22 cell line'
   elif re.search(r'Hela',fn,re.I): r['characteristics[organism part]']='not applicable'; r['characteristics[cell type]']='HeLa cell line'
   r['characteristics[single cell isolation protocol]']='not applicable'
   r['characteristics[individual]']='not applicable'
   m=re.search(r'_(1|50)(?:_|\.)',fn)
   if m: r['characteristics[cells per well]']=m.group(1); r['characteristics[sample type]']='single cell' if m.group(1)=='1' else 'pooled'
 with open(dst,'w',encoding='utf-8',newline='') as f: w=csv.DictWriter(f,fieldnames=fields,delimiter='\t',lineterminator='\n'); w.writeheader(); w.writerows(rows)
if __name__=='__main__': main(sys.argv[1],sys.argv[2])
