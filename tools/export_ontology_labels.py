#!/usr/bin/env python3
"""Write the ontology labels the SDRF validator accepts for the design legend
columns, as `column<TAB>label` lines.

Reads the ontologies each column's `ontology` validator names from the
installed sdrf-pipelines templates, and the labels from the validator's own
parquet cache, so the agent's gate and the validator agree. Run it with the
validator's Python (it needs sdrf_pipelines, pandas and pyyaml).

    ~/.venvs/pride-scp-sdrf-main/bin/python tools/export_ontology_labels.py \
        [--cache ~/.cache/sdrf-ols-cache-v13/sdrf-pipelines/ontologies] \
        [--output ~/.cache/pride-scp/ontology_labels.tsv]
"""

import argparse
import glob
import os
from pathlib import Path

import pandas as pd
import sdrf_pipelines
import yaml

COLUMNS = (
    "characteristics[cell type]",
    "characteristics[organism part]",
    "characteristics[disease]",
)


def column_ontologies(templates_dir: Path) -> dict[str, set[str]]:
    """Ontologies of each column's `ontology` validator, over all templates."""
    found: dict[str, set[str]] = {c: set() for c in COLUMNS}
    for path in sorted(templates_dir.rglob("*.yaml")):
        try:
            doc = yaml.safe_load(path.read_text())
        except yaml.YAMLError:
            continue
        for column in (doc or {}).get("columns", []) if isinstance(doc, dict) else []:
            name = column.get("name") if isinstance(column, dict) else None
            if name not in found:
                continue
            for validator in column.get("validators") or []:
                if validator.get("validator_name") == "ontology":
                    params = validator.get("params") or {}
                    found[name].update(o.lower() for o in params.get("ontologies") or [])
    return found


def default_cache() -> str:
    hits = sorted(glob.glob(os.path.expanduser("~/.cache/sdrf-ols-cache-v*/sdrf-pipelines/ontologies")))
    return hits[-1] if hits else ""


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--cache", default=default_cache())
    parser.add_argument("--output", default=os.path.expanduser("~/.cache/pride-scp/ontology_labels.tsv"))
    args = parser.parse_args()
    templates = Path(sdrf_pipelines.__file__).parent / "sdrf" / "sdrf-templates"
    ontologies = column_ontologies(templates)
    cache = Path(args.cache)
    labels: dict[str, set[str]] = {}
    for column, names in ontologies.items():
        if not names:
            raise SystemExit(f"no ontology validator for {column} in {templates}")
        out: set[str] = set()
        for name in sorted(names):
            path = cache / f"{name}.parquet"
            if not path.exists():
                # The validator cannot check against it either.
                print(f"{column}: no {path}; skipped")
                continue
            frame = pd.read_parquet(path, columns=["label"])
            out.update(str(v).strip().lower() for v in frame["label"].dropna())
        labels[column] = {v for v in out if v and "\t" not in v and "\n" not in v}
        print(f"{column}: {sorted(names)} {len(labels[column])} labels")
    Path(args.output).parent.mkdir(parents=True, exist_ok=True)
    with open(args.output, "w") as fh:
        for column in COLUMNS:
            for label in sorted(labels[column]):
                fh.write(f"{column}\t{label}\n")
    print(args.output)


if __name__ == "__main__":
    main()
