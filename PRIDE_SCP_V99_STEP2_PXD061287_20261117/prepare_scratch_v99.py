#!/usr/bin/env python3
"""Stage the locked PXD061287 step-2 workspace into disposable node-local scratch (v99).

Same contract as the v64 PXD041388 stager: verify SHA-locked inputs, refuse symlinks/overwrite/overlap, copy, adapt the
two v36 command lines in AGENTS.md for the Codon container, append the Codon runtime section, re-verify. The hidden
answer is never in the source workspace, so it cannot be staged.
"""
import argparse
import hashlib
import json
from pathlib import Path
import shutil

ACCESSION = 'PXD061287'
# v99 step 2b: allowed frozen workspaces (positive control, negative control), keyed by WORKSPACE_LOCK sha -> baseline sha.
ALLOWED = {'ddd6b51b5fd863c13e1fdb1562255d74f5c1bd749290c416d002789a51ddeabc':
               '8402b086f881403ffcfbadf85babd2d98c3eb7e42a01f11558a8041a64ec2a51',
           'dcec9f282f80eafc5ff7e7810b7f5dabb23f2e031ebcdfb0ae6742e7304633bb':
               '7a34bffd0fbfc829de5be30fdbc526cb53cd2f585c59e8599db8d6749478a5aa'}
MISSING = ('candidate.sdrf.tsv', 'candidate.original.sdrf.tsv', 'WORKSPACE_LOCK.json',
           'apply_evidence_edits.py', 'validate_workspace.py', 'AGENTS.md', 'TASK.md', 'change_ledger.tsv')
PARSER = '/opt/pride-scp/venv/bin/parse_sdrf'


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def verify(path):
    if not path.is_dir():
        raise ValueError('Workspace not found')
    for obj in path.rglob('*'):
        if obj.is_symlink():
            raise ValueError(f'Symlink not allowed in source workspace: {obj.relative_to(path)}')
        if 'expected_answer' in obj.name or obj.name.startswith('hidden'):
            raise ValueError('Answer material inside workspace')
    for name in MISSING:
        if not (path / name).is_file():
            raise ValueError(f'Missing source input: {name}')
    lock_sha = sha(path / 'WORKSPACE_LOCK.json')
    if lock_sha not in ALLOWED:
        raise ValueError('Workspace lock SHA mismatch')
    for name in ('candidate.sdrf.tsv', 'candidate.original.sdrf.tsv'):
        if sha(path / name) != ALLOWED[lock_sha]:
            raise ValueError(f'Frozen SDRF SHA mismatch: {name}')
    lock = json.loads((path / 'WORKSPACE_LOCK.json').read_text())
    if lock.get('accession') != ACCESSION:
        raise ValueError('Accession mismatch')
    for rel, h in lock['immutable_files_sha256'].items():
        if sha(path / rel) != h:
            raise ValueError('Immutable file SHA mismatch: ' + rel)


def stage(src, dest):
    verify(src)
    if dest.exists():
        raise ValueError('Destination exists; refusing overwrite')
    if dest.is_relative_to(src) or src.is_relative_to(dest):
        raise ValueError('Overlapping paths not allowed')
    shutil.copytree(src, dest)
    ag = dest / 'AGENTS.md'
    text = ag.read_text(encoding='utf-8')
    before = '$HOME/.venvs/pride-scp-sdrf-016/bin/python'
    if text.count(before) != 2:
        raise ValueError('Unexpected v36 command references; abort staging')
    text = text.replace(before + ' apply_evidence_edits.py', 'python apply_evidence_edits.py')
    text = text.replace(before + ' validate_workspace.py --workspace .',
                        f'python validate_workspace.py --workspace . --validator {PARSER}')
    text += ('\n\n## Codon runtime adaptation (disposable shadow run)\n\n'
             f'- This is a node-local, disposable copy of the locked {ACCESSION} workspace.\n'
             '- Use the working directory for all relative file paths.\n'
             '- Use `python` to run apply_evidence_edits.py. Only this deterministic tool can apply candidate changes.\n'
             f'- Run `python validate_workspace.py --workspace . --validator {PARSER}`.\n'
             '- The offline ontology cache is available through XDG_CACHE_HOME. Do not change it.\n'
             '- Use JCode native read, search, shell, write, and edit tools as needed for evidence and proposals.\n'
             '- DO NOT modify candidate.sdrf.tsv directly, WORKSPACE_LOCK.json, candidate.original.sdrf.tsv, source evidence, or validator scripts.\n'
             '- The original Codon/NFS workspace is not mounted into this agent container. Do not attempt to access paths outside this scratch workspace.\n'
             '- Two separate cleavage agent columns exist. Do not merge or delete them.\n'
             '- If a primary source is unavailable, record an unresolved question. Do not invent values.\n'
             '- Do not access unrelated system paths. Never execute Git commands, install tools, or submit scientific data.\n')
    ag.write_text(text, encoding='utf-8')
    verify(dest)
    lock_sha = sha(dest / 'WORKSPACE_LOCK.json')
    return {'workspace': str(dest), 'accession': ACCESSION, 'frozen_candidate_sha': ALLOWED[lock_sha],
            'workspace_lock_sha': lock_sha, 'adapted_agents_sha': sha(ag),
            'scientific_approval': False, 'submission_allowed': False}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--workspace', type=Path, required=True)
    ap.add_argument('--scratch', type=Path, required=True)
    args = ap.parse_args()
    try:
        print(json.dumps(stage(args.workspace.resolve(), args.scratch.resolve()), indent=2))
    except (OSError, ValueError) as exc:
        print('STAGE=BLOCKED', str(exc))
        return 2
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
