#!/usr/bin/env python3
"""Create a portable, accession-scoped input bundle for offline HPC semantic extraction."""
from __future__ import annotations

import argparse
import csv
import hashlib
import json
import re
import shutil
from pathlib import Path
from typing import Iterable

VERSION = "pride-scp-hpc-semantic-input-bundler-v0.1"
PUBLICATION_CONTENT_EXTENSIONS = {
    ".csv",
    ".html",
    ".json",
    ".jsonl",
    ".md",
    ".pdf",
    ".tsv",
    ".txt",
    ".xml",
    ".xls",
    ".xlsx",
}
PUBLICATION_TEXT_EXTENSIONS = {
    ".csv",
    ".html",
    ".json",
    ".jsonl",
    ".md",
    ".tsv",
    ".txt",
    ".xml",
}
PUBLICATION_STRUCTURED_EXTENSIONS = {".csv", ".json", ".jsonl", ".tsv", ".xls", ".xlsx"}


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def read_accessions(path: Path) -> list[str]:
    vals = []
    seen = set()
    for raw in path.read_text(errors="replace").splitlines():
        acc = raw.strip().upper()
        if acc and not acc.startswith("#") and acc not in seen:
            seen.add(acc); vals.append(acc)
    return vals


def first(row: dict[str, str], *keys: str) -> str:
    for k in keys:
        v = (row.get(k) or "").strip()
        if v:
            return v
    return ""


def resolve_content_path(raw: str, manifest: Path) -> Path | None:
    if not raw:
        return None
    p = Path(raw)
    if not p.is_absolute():
        p = manifest.parent / p
    return p


def is_file(path: Path | None) -> bool:
    if path is None:
        return False
    try:
        return path.is_file()
    except OSError:
        return False


def is_dir(path: Path) -> bool:
    try:
        return path.is_dir()
    except OSError:
        return False


def title_tokens(value: str) -> set[str]:
    return {
        token
        for token in re.findall(r"[a-z0-9]{4,}", value.lower())
        if token not in {"with", "from", "using", "into", "based", "study", "data"}
    }


def publication_content_is_compatible(row: dict[str, str]) -> bool:
    """Reject an obviously unrelated publication crosswalk entry.

    The publication refresh pipeline can preserve a stale project-reference row.
    Do not expose its full text to the agent when the manifest has no exact-accession
    confirmation, no title-overlap score, and the two titles share no meaningful
    vocabulary. Unknown or incomplete metadata remains eligible for manual review.
    """
    content = first(row, "publication_content_text_path", "publication_content_path")
    if not content:
        return True
    exact = first(row, "external_recovery_exact_accession").lower()
    overlap = first(row, "external_recovery_title_overlap")
    if exact in {"true", "yes", "1"} or overlap:
        return True
    dataset = title_tokens(first(row, "dataset_title"))
    publication = title_tokens(first(row, "publication_title"))
    if not dataset or not publication:
        return True
    return bool(dataset & publication)


def accession_in_content(row: dict[str, str], manifest: Path, accession: str) -> bool:
    """True when the publication text of the row names the accession.

    The data availability statement of a paper names the PRIDE accession of
    its data. This confirms the crosswalk entry also when the titles share no
    word ("SMD-IPTL 4-plex yeast and BSA-yeast" and "Selective
    Maleylation-Directed Isobaric Peptide Termini Labeling").
    """
    path = resolve_content_path(first(row, "publication_content_text_path"), manifest)
    if not is_file(path) or path.suffix.lower() not in PUBLICATION_TEXT_EXTENSIONS:
        return False
    try:
        text = path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return False
    return re.search(rf"\b{re.escape(accession)}\b", text, re.IGNORECASE) is not None


def publication_fallback_candidates(manifest: Path, accession: str) -> list[Path]:
    prefix = accession.strip().lower()
    if not prefix:
        return []
    candidates = []
    for dirname in ("publication_texts", "publication_content"):
        directory = manifest.parent / dirname
        if not is_dir(directory):
            continue
        candidates.extend(
            path
            for path in directory.iterdir()
            if is_file(path)
            and path.name.lower().startswith(prefix)
            and path.suffix.lower() in PUBLICATION_CONTENT_EXTENSIONS
        )
    return sorted(
        set(candidates),
        key=lambda path: (
            path.name.lower() != f"{prefix}.txt",
            "supplement" not in path.name.lower(),
            str(path),
        ),
    )


def copy_snapshot(accessions: Iterable[str], snapshot: Path, out: Path) -> dict[str, int]:
    counts = {"projects": 0, "files": 0, "missing_projects": 0, "missing_files": 0}
    for sub in ("projects", "files"):
        (out / "snapshot" / sub).mkdir(parents=True, exist_ok=True)
    for acc in accessions:
        project_candidates = [snapshot / "projects" / f"{acc}.json", snapshot / "project" / f"{acc}.json", snapshot / f"{acc}.json"]
        src = next((p for p in project_candidates if p.is_file()), None)
        if src:
            shutil.copy2(src, out / "snapshot" / "projects" / f"{acc}.json"); counts["projects"] += 1
        else:
            counts["missing_projects"] += 1
        fsrc = snapshot / "files" / f"{acc}.json"
        if fsrc.is_file():
            shutil.copy2(fsrc, out / "snapshot" / "files" / f"{acc}.json"); counts["files"] += 1
        else:
            counts["missing_files"] += 1
    return counts


def rewrite_manifest(accessions: set[str], manifest: Path, out: Path) -> dict[str, int]:
    content_dir = out / "publication_content"
    content_dir.mkdir(parents=True, exist_ok=True)
    with manifest.open(newline="", errors="replace") as fh:
        reader = csv.DictReader(fh, delimiter="\t")
        fieldnames = list(reader.fieldnames or [])
        rows = list(reader)
    for field in ("publication_content_text_path", "publication_content_path"):
        if field not in fieldnames:
            fieldnames.append(field)
    selected = []
    copied_by_sha: dict[str, str] = {}
    fallback_dir = out / "publication_texts"
    fallback_dir.mkdir(parents=True, exist_ok=True)
    counts = {
        "rows": 0,
        "texts_copied": 0,
        "fallback_texts_copied": 0,
        "rows_without_local_text": 0,
    }
    for row in rows:
        acc = first(row, "accession", "project_accession", "pxd").upper()
        if acc not in accessions:
            continue
        counts["rows"] += 1
        if not publication_content_is_compatible(row) and not accession_in_content(row, manifest, acc):
            row["publication_content_text_path"] = ""
            row["publication_content_path"] = ""
            counts.setdefault("incompatible_publication_rows", 0)
            counts["incompatible_publication_rows"] += 1
            selected.append(row)
            continue
        raw_text_path = first(row, "publication_content_text_path", "text_path", "content_text_path")
        raw_content_path = first(row, "publication_content_path", "content_path", "publication_path")
        text_src = resolve_content_path(raw_text_path, manifest)
        content_src = resolve_content_path(raw_content_path, manifest)
        fallbacks = publication_fallback_candidates(manifest, acc)
        if not is_file(text_src):
            text_src = next(
                (path for path in fallbacks if path.suffix.lower() in PUBLICATION_TEXT_EXTENSIONS),
                None,
            )
        if not is_file(content_src):
            content_src = next(
                (path for path in fallbacks if path.suffix.lower() in PUBLICATION_STRUCTURED_EXTENSIONS),
                None,
            )
        for fallback in fallbacks:
            destination = fallback_dir / fallback.name
            if not is_file(destination):
                shutil.copy2(fallback, destination)
                counts["fallback_texts_copied"] += 1

        def copy_content(src: Path | None) -> str:
            if not is_file(src):
                return ""
            digest = sha256_file(src)
            if digest in copied_by_sha:
                return copied_by_sha[digest]
            else:
                safe_name = src.name.replace(" ", "_")
                dst_name = f"{digest[:16]}_{safe_name}"
                dst = content_dir / dst_name
                if not dst.is_file():
                    shutil.copy2(src, dst)
                rel = str(Path("publication_content") / dst_name)
                copied_by_sha[digest] = rel
                counts["texts_copied"] += 1
            return rel

        text_rel = copy_content(text_src)
        content_rel = copy_content(content_src)
        row["publication_content_text_path"] = text_rel
        row["publication_content_path"] = content_rel
        if not text_rel and not content_rel:
            counts["rows_without_local_text"] += 1
        selected.append(row)
    out_manifest = out / "publication_manifest.tsv"
    with out_manifest.open("w", newline="") as fh:
        writer = csv.DictWriter(fh, fieldnames=fieldnames, delimiter="\t", lineterminator="\n", extrasaction="ignore")
        writer.writeheader(); writer.writerows(selected)
    return counts


def copy_v053(src: Path | None, out: Path) -> int:
    if not src or not src.is_dir():
        return 0
    dst = out / "v053_audit"
    dst.mkdir(parents=True, exist_ok=True)
    copied = 0
    for name in ("branch_contracts.tsv", "branch_file_membership.tsv", "join_evidence.tsv", "relation_assessments.tsv", "accession_summary.tsv"):
        p = src / name
        if p.is_file():
            shutil.copy2(p, dst / name); copied += 1
    return copied


def copy_explicit_mapping_manifest(src: Path | None, out: Path) -> str:
    if not src:
        return ""
    if not src.is_file():
        raise SystemExit(f"explicit row-mapping manifest missing: {src}")
    destination = out / "explicit_row_mapping_manifest.tsv"
    shutil.copy2(src, destination)
    return destination.name


def copy_annotations(
    accessions: Iterable[str],
    annotations_root: Path | None,
    out: Path,
) -> dict[str, int]:
    counts = {
        "accessions_with_annotations": 0,
        "accessions_without_annotations": 0,
        "files_copied": 0,
        "bytes_copied": 0,
    }
    accessions = list(accessions)
    if annotations_root is None:
        counts["accessions_without_annotations"] = len(accessions)
        return counts
    root = annotations_root.resolve()
    destination_root = out / "annotations"
    for accession in accessions:
        source = root / accession
        if not source.is_dir():
            counts["accessions_without_annotations"] += 1
            continue
        copied_for_accession = 0
        for path in sorted(source.rglob("*")):
            if not path.is_file():
                continue
            relative = path.relative_to(source)
            destination = destination_root / accession / relative
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(path, destination)
            counts["files_copied"] += 1
            counts["bytes_copied"] += path.stat().st_size
            copied_for_accession += 1
        if copied_for_accession:
            counts["accessions_with_annotations"] += 1
        else:
            counts["accessions_without_annotations"] += 1
    return counts


def copy_design_discovery(
    accessions: Iterable[str],
    design_root: Path | None,
    out: Path,
) -> dict[str, int]:
    """Copy accession-scoped design-discovery caches into the portable bundle.

    The SDRF agent already consumes ``--design-discovery-dir`` and treats its
    recovered publication text as manuscript evidence.  Keeping that cache in
    the HPC bundle makes the evidence path reproducible instead of relying on a
    workstation-only directory that is absent on the compute node.
    """
    counts = {
        "accessions_with_design_discovery": 0,
        "accessions_without_design_discovery": 0,
        "files_copied": 0,
        "bytes_copied": 0,
    }
    accessions = list(accessions)
    if design_root is None:
        counts["accessions_without_design_discovery"] = len(accessions)
        return counts
    root = design_root.resolve()
    destination_root = out / "design_discovery"
    for accession in accessions:
        source = root / accession
        if not source.is_dir():
            counts["accessions_without_design_discovery"] += 1
            continue
        copied_for_accession = 0
        for path in sorted(source.rglob("*")):
            if not path.is_file():
                continue
            relative = path.relative_to(source)
            destination = destination_root / accession / relative
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(path, destination)
            counts["files_copied"] += 1
            counts["bytes_copied"] += path.stat().st_size
            copied_for_accession += 1
        if copied_for_accession:
            counts["accessions_with_design_discovery"] += 1
        else:
            counts["accessions_without_design_discovery"] += 1
    return counts


def run(args: argparse.Namespace) -> int:
    accessions = read_accessions(args.accessions_file)
    if not accessions:
        raise SystemExit("no accessions found")
    out = args.output.resolve()
    if out.exists() and args.rebuild:
        shutil.rmtree(out)
    out.mkdir(parents=True, exist_ok=True)
    (out / "accessions.txt").write_text("\n".join(accessions) + "\n")
    snapshot_counts = copy_snapshot(accessions, args.snapshot.resolve(), out)
    manifest_counts = rewrite_manifest(set(accessions), args.publication_manifest.resolve(), out)
    annotation_counts = copy_annotations(
        accessions,
        args.annotations_root.resolve() if args.annotations_root else None,
        out,
    )
    design_discovery_counts = copy_design_discovery(
        accessions,
        args.design_discovery_root,
        out,
    )
    v053_files = copy_v053(args.v053_audit.resolve() if args.v053_audit else None, out)
    explicit_mapping_manifest = copy_explicit_mapping_manifest(
        args.explicit_row_mapping_manifest.resolve() if args.explicit_row_mapping_manifest else None,
        out,
    )
    seed_graph = ""
    if args.seed_graph:
        src = args.seed_graph.resolve()
        if not src.is_file():
            raise SystemExit(f"seed graph missing: {src}")
        dst = out / "seed_graph.sqlite"
        shutil.copy2(src, dst)
        seed_graph = str(dst.name)
    summary = {
        "bundler_version": VERSION,
        "accessions": len(accessions),
        "snapshot": snapshot_counts,
        "publication_manifest": manifest_counts,
        "annotations": annotation_counts,
        "design_discovery": design_discovery_counts,
        "v053_files": v053_files,
        "explicit_row_mapping_manifest": explicit_mapping_manifest,
        "seed_graph": seed_graph,
        "bundle_root": str(out),
    }
    (out / "bundle_summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    hashes = []
    for p in sorted(x for x in out.rglob("*") if x.is_file() and x.name != "bundle.sha256"):
        hashes.append(f"{sha256_file(p)}  {p.relative_to(out)}")
    (out / "bundle.sha256").write_text("\n".join(hashes) + "\n")
    print(json.dumps(summary, indent=2))
    return 0


def self_test() -> None:
    import tempfile
    with tempfile.TemporaryDirectory() as td:
        root = Path(td); snap = root / "snap"; (snap / "projects").mkdir(parents=True); (snap / "files").mkdir()
        acc = "PXD900001"
        (snap / "projects" / f"{acc}.json").write_text('{"title":"Synthetic SCP"}')
        (snap / "files" / f"{acc}.json").write_text('[]')
        txt = root / "paper.txt"; txt.write_text("single cell proteomics")
        manifest = root / "manifest.tsv"
        manifest.write_text(
            "accession\tpublication_content_text_path\tpublication_content_path\n"
            + f"{acc}\t{txt}\t{txt}\n"
        )
        al = root / "accessions.txt"; al.write_text(acc + "\n")
        args = argparse.Namespace(
            accessions_file=al,
            snapshot=snap,
            publication_manifest=manifest,
            output=root / "bundle",
            annotations_root=None,
            design_discovery_root=None,
            seed_graph=None,
            v053_audit=None,
            explicit_row_mapping_manifest=None,
            rebuild=True,
        )
        run(args)
        rows = list(csv.DictReader((root/"bundle"/"publication_manifest.tsv").open(), delimiter="\t"))
        rel = Path(rows[0]["publication_content_text_path"])
        assert not rel.is_absolute() and (root/"bundle"/rel).is_file()
        fallback_dir = root / "publication_texts"
        fallback_dir.mkdir()
        fallback = fallback_dir / f"{acc}_supplementary.txt"
        fallback.write_text("mapping table")
        manifest.write_text(
            "accession\tpublication_content_text_path\tpublication_content_path\n"
            + f"{acc}\tmissing.txt\tmissing.txt\n"
        )
        run(args)
        assert (root / "bundle" / "publication_texts" / fallback.name).is_file()
        rows = list(csv.DictReader((root / "bundle" / "publication_manifest.tsv").open(), delimiter="\t"))
        rel = Path(rows[0]["publication_content_text_path"])
        assert (root / "bundle" / rel).is_file()
        design_root = root / "design"
        design_accession = design_root / acc
        design_accession.mkdir(parents=True)
        (design_accession / "publication_fulltext.txt").write_text(
            "Proteins were digested with trypsin."
        )
        args.design_discovery_root = design_root
        run(args)
        copied_design = root / "bundle" / "design_discovery" / acc / "publication_fulltext.txt"
        assert copied_design.read_text() == "Proteins were digested with trypsin."
        mismatch = root / "mismatch.txt"
        mismatch.write_text("unrelated manuscript")
        manifest.write_text(
            "accession\tdataset_title\tpublication_title\tpublication_content_path\n"
            + f"{acc}\tSingle-cell proteomics workflow\tArabidopsis drought response\t{mismatch}\n"
        )
        run(args)
        rows = list(csv.DictReader((root / "bundle" / "publication_manifest.tsv").open(), delimiter="\t"))
        assert rows[0]["publication_content_path"] == ""
        # The same titles, but the text names the accession: the text stays.
        named = root / "named.txt"
        named.write_text(f"Data are available via PRIDE with identifier {acc}.")
        manifest.write_text(
            "accession\tdataset_title\tpublication_title\tpublication_content_text_path\n"
            + f"{acc}\tSingle-cell proteomics workflow\tArabidopsis drought response\t{named}\n"
        )
        run(args)
        rows = list(csv.DictReader((root / "bundle" / "publication_manifest.tsv").open(), delimiter="\t"))
        assert rows[0]["publication_content_text_path"] != ""

        annotations = root / "annotations" / acc
        annotations.mkdir(parents=True)
        annotation_file = annotations / "samples.evidence.txt"
        annotation_file.write_text("raw_01.RAW maps to sample 1")
        args.annotations_root = root / "annotations"
        run(args)
        copied = root / "bundle" / "annotations" / acc / annotation_file.name
        assert copied.read_text() == annotation_file.read_text()
        assert json.loads((root / "bundle" / "bundle_summary.json").read_text())["annotations"]["files_copied"] == 1
    print("prepare_hpc_semantic_inputs self-test: PASS")


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("--accessions-file", type=Path)
    p.add_argument("--snapshot", type=Path)
    p.add_argument("--publication-manifest", type=Path)
    p.add_argument("--output", type=Path)
    p.add_argument("--annotations-root", type=Path)
    p.add_argument("--design-discovery-root", type=Path)
    p.add_argument("--seed-graph", type=Path)
    p.add_argument("--v053-audit", type=Path)
    p.add_argument("--explicit-row-mapping-manifest", type=Path)
    p.add_argument("--rebuild", action="store_true")
    p.add_argument("--self-test", action="store_true")
    args = p.parse_args()
    if args.self_test:
        self_test(); return 0
    if not all((args.accessions_file, args.snapshot, args.publication_manifest, args.output)):
        raise SystemExit("--accessions-file, --snapshot, --publication-manifest and --output are required")
    return run(args)

if __name__ == "__main__":
    raise SystemExit(main())
