#!/usr/bin/env bash
# List acquisition units inside every repository archive (ZIP, RAR, 7z) for a
# set of accessions, writing <annotations>/<PXD>/<PXD>.{zip,rar7z}.archive_members.tsv
# where `pride-scp sdrf-agent --annotations-dir` picks them up.
#
# Usage: scripts/list_all_archives.sh ACCESSIONS_FILE SNAPSHOT_DIR ANNOTATIONS_DIR [PARALLEL]
# Requires python3. RAR/7z header readers need `rarfile` and `py7zr`: set
# ARCHIVE_PYTHON to a python that has both, or have `uv` on PATH (`uv run --with`).
# Without either, RAR/7z archives stay unlisted (fail closed) and the reason is
# logged in <PXD>/rar7z.log.
set -euo pipefail
acc_file=$1 snapshot=$2 out=$3 parallel=${4:-6}
here=$(cd "$(dirname "$0")/.." && pwd)

rar7z_runner() {
  if [ -n "${ARCHIVE_PYTHON:-}" ]; then
    "$ARCHIVE_PYTHON" -c 'import rarfile, py7zr' 2>/dev/null && { echo "$ARCHIVE_PYTHON"; return; }
    echo "ARCHIVE_PYTHON=$ARCHIVE_PYTHON lacks rarfile/py7zr" >&2
  fi
  if command -v uv >/dev/null 2>&1; then echo "uv run -q --with rarfile --with py7zr python3"; return; fi
  python3 -c 'import rarfile, py7zr' 2>/dev/null && { echo python3; return; }
  echo ""
}
RAR7Z_RUNNER=$(rar7z_runner)
[ -n "$RAR7Z_RUNNER" ] || echo "warning: no RAR/7z reader (set ARCHIVE_PYTHON or install uv); RAR/7z archives stay unlisted" >&2

list_one() {
  local a=$1 files="$snapshot/files/$1.json" dir="$out/$1"
  [ -f "$files" ] || { echo "$a: no files json" >&2; return 0; }
  python3 -c "import json,sys; d=json.load(open(sys.argv[1])); items=d if isinstance(d,list) else d.get('files',[]); sys.exit(0 if any(str(f.get('fileName','')).lower().endswith(('.zip','.rar','.7z')) for f in items) else 1)" "$files" || return 0
  mkdir -p "$dir"
  python3 "$here/tools/list_archive_members.py" --accession "$a" --files-json "$files" \
    --output "$dir/$a.zip.archive_members.tsv" --state-dir "$dir/.state" 2> "$dir/zip.log" || echo "$a: zip listing failed" >&2
  if [ -n "$RAR7Z_RUNNER" ]; then
    $RAR7Z_RUNNER "$here/tools/list_rar_7z_members.py" --accession "$a" --files-json "$files" \
      --output "$dir/$a.rar7z.archive_members.tsv" 2> "$dir/rar7z.log" || echo "$a: rar/7z listing failed" >&2
  else
    echo "no RAR/7z reader (set ARCHIVE_PYTHON or install uv); RAR/7z archives left unlisted" > "$dir/rar7z.log"
  fi
  # Header-only listings carry no acquisitions; remove them so the loader sees nothing.
  for f in "$dir"/*.archive_members.tsv; do [ "$(wc -l < "$f")" -gt 1 ] || rm -f -- "$f"; done
  echo "$a: $(cat "$dir"/*.archive_members.tsv 2>/dev/null | grep -vc '^accession' || true) units"
}
export -f list_one
export snapshot out here RAR7Z_RUNNER
grep -E '^PXD[0-9]+' "$acc_file" | xargs -P "$parallel" -I{} bash -c 'list_one {}'
