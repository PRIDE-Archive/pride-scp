#!/usr/bin/env python3
"""Vendor the bigbio/sdrf-templates definitions as one JSON file for pride-scp.

Usage: scripts/vendor_sdrf_templates.py --source PATH_TO_SDRF_TEMPLATES_CHECKOUT
The latest version of each template (from templates.yaml) is kept with the
fields that pride-scp needs: layer, parent, exclusions and the column list.
A column keeps its error-level value patterns (`pattern` and `identifier`
validators) as `value_patterns`. The list is empty when the column has only
other validators, because these replace the validators of the parent template.
"""
import argparse
import json
import re
import subprocess
from pathlib import Path

import yaml

COLUMN_KEYS = ("name", "requirement", "cardinality", "allow_not_available",
               "allow_not_applicable", "default", "ontology_accession")


def value_patterns(column):
    """Error-level value patterns of a column: the `pattern` validators and the
    `identifier` validators (as the pattern that sdrf-pipelines builds from
    `charset` and `special_values`)."""
    out = []
    for v in column.get("validators") or []:
        params = v.get("params") or {}
        if params.get("error_level", "error") != "error":
            continue
        if v.get("validator_name") == "pattern" and params.get("pattern"):
            out.append({"pattern": params["pattern"], "case_sensitive": bool(params.get("case_sensitive", False))})
        elif v.get("validator_name") == "identifier":
            charset = params.get("charset", "[A-Za-z0-9_-]")
            special = "".join(f"|^{re.escape(s)}$" for s in params.get("special_values") or [])
            out.append({"pattern": f"^{charset}+${special}", "case_sensitive": False})
    return out


def column_entry(column):
    entry = {k: column[k] for k in COLUMN_KEYS if k in column}
    # A column with validators replaces the validators of the parent template
    # (sdrf-pipelines registry), so an empty list is kept too.
    if "validators" in column:
        entry["value_patterns"] = value_patterns(column)
    return entry


def excludes(value):
    """Template names in an `excludes` block (a list, or a mapping with a `templates` list)."""
    if isinstance(value, dict):
        value = value.get("templates") or []
    return [e if isinstance(e, str) else e.get("name") for e in value or []]


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--source", required=True, type=Path)
    parser.add_argument("--output", type=Path, default=Path(__file__).resolve().parents[1]
                        / "crates/pride-scp-sdrf/templates/sdrf_templates.json")
    args = parser.parse_args()
    manifest = yaml.safe_load((args.source / "templates.yaml").read_text())
    commit = subprocess.run(["git", "-C", str(args.source), "rev-parse", "HEAD"],
                            capture_output=True, text=True, check=True).stdout.strip()
    templates = {}
    for name, info in sorted(manifest["templates"].items()):
        version = info["latest"]
        data = yaml.safe_load((args.source / name / version / f"{name}.yaml").read_text())
        templates[name] = {
            "version": version,
            "layer": data.get("layer"),
            "extends": (data.get("extends") or "").split("@")[0] or None,
            "usable_alone": bool(data.get("usable_alone")),
            "mutually_exclusive_with": data.get("mutually_exclusive_with") or [],
            "excludes": excludes(data.get("excludes")),
            "requires_layers": [r["layer"] for r in data.get("requires") or [] if isinstance(r, dict) and "layer" in r],
            "description": " ".join((data.get("description") or "").split()),
            "columns": [column_entry(c) for c in data.get("columns") or []],
        }
    out = {
        "source": "https://github.com/bigbio/sdrf-templates",
        "commit": commit,
        "license": "Apache-2.0",
        "templates": templates,
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(out, indent=1, sort_keys=True) + "\n", encoding="utf-8")
    print(f"{len(templates)} templates from {commit} -> {args.output}")


if __name__ == "__main__":
    main()
