#!/usr/bin/env bash
# List acquisition units inside every repository archive (ZIP, RAR, 7z) for a
# set of accessions, writing <annotations>/<PXD>/<PXD>.{zip,rar7z}.archive_members.tsv
# where `pride-scp sdrf-agent --annotations-dir` picks them up.
#
# Usage: scripts/list_all_archives.sh ACCESSIONS_FILE SNAPSHOT_DIR ANNOTATIONS_DIR [PARALLEL]
# Requires python3 and uv (RAR/7z header readers run via `uv run --with rarfile --with py7zr`).
set -euo pipefail
acc_file=$1 snapshot=$2 out=$3 parallel=${4:-6}
here=$(cd "$(dirname "$0")/.." && pwd)

list_one() {
  local a=$1 files="$snapshot/files/$1.json" dir="$out/$1"
  [ -f "$files" ] || { echo "$a: no files json" >&2; return 0; }
  python3 -c "import json,sys; d=json.load(open(sys.argv[1])); items=d if isinstance(d,list) else d.get('files',[]); sys.exit(0 if any(str(f.get('fileName','')).lower().endswith(('.zip','.rar','.7z')) for f in items) else 1)" "$files" || return 0
  mkdir -p "$dir"
  python3 "$here/tools/list_archive_members.py" --accession "$a" --files-json "$files" \
    --output "$dir/$a.zip.archive_members.tsv" --state-dir "$dir/.state" 2> "$dir/zip.log" || echo "$a: zip listing failed" >&2
  uv run -q --with rarfile --with py7zr "$here/tools/list_rar_7z_members.py" --accession "$a" --files-json "$files" \
    --output "$dir/$a.rar7z.archive_members.tsv" 2> "$dir/rar7z.log" || echo "$a: rar/7z listing failed" >&2
  # Header-only listings carry no acquisitions; remove them so the loader sees nothing.
  for f in "$dir"/*.archive_members.tsv; do [ "$(wc -l < "$f")" -gt 1 ] || rm -f -- "$f"; done
  echo "$a: $(cat "$dir"/*.archive_members.tsv 2>/dev/null | grep -vc '^accession' || true) units"
}
export -f list_one
export snapshot out here
grep -E '^PXD[0-9]+' "$acc_file" | xargs -P "$parallel" -I{} bash -c 'list_one {}'
