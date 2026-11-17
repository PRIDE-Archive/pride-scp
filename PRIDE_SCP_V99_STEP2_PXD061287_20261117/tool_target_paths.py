#!/usr/bin/env python3
"""Print the target file paths of a jcode write/edit/apply_patch tool input (JSON on stdin), one per line."""
import json
import re
import sys

try:
    d = json.load(sys.stdin)
except Exception:
    sys.exit(0)
paths = [d[k] for k in ('file_path', 'path') if isinstance(d.get(k), str)]
patch = d.get('patch_text') or d.get('patch') or d.get('input') or ''
if isinstance(patch, str):
    paths += re.findall(r'^\*\*\* (?:Add|Update|Delete) File: (.+)$', patch, re.M)
    paths += re.findall(r'^\+\+\+ (?:b/)?(.+)$', patch, re.M)
for p in paths:
    print(p.strip())
