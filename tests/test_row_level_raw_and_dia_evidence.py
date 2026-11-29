from pathlib import Path
import sys

SCRIPTS = Path(__file__).resolve().parents[1] / "scripts"
sys.path.insert(0, str(SCRIPTS))

from sdrf_generalized_evidence_graph import parse_join_evidence
from sdrf_structured_mapping_resolver import canonical_record


def test_join_evidence_matches_each_row_by_raw_basename_not_row_order():
    data = (
        b"raw file\tchannel\tacquisition method\n"
        b"/vendor/export/run_B.raw\t127N\tDIA\n"
        b"run_A.RAW\t126\tDDA\n"
    )
    joins = parse_join_evidence(
        "PXDTEST", "mapping.tsv", "fixture", data, ["run_A.RAW", "run_B.raw"]
    )

    assert [(join.repository_raw, join.channels) for join in joins] == [
        ("run_B.raw", ["127N"]),
        ("run_A.RAW", ["126"]),
    ]
    assert {join.join_method for join in joins} == {"exact_repository_raw"}


def test_narrow_window_dia_evidence_resolves_row_acquisition_method():
    record = canonical_record(
        {
            "raw file": "/analysis/narrow-window/run_01.raw",
            "sample name": "single-cell-01",
            "acquisition method": "data-independent acquisition (narrow-window DIA)",
        },
        Path("narrow_window_evidence.tsv"),
    )

    assert record is not None
    assert record["raw_file"] == "/analysis/narrow-window/run_01.raw"
    assert record["comment[proteomics data acquisition method]"] == (
        "data-independent acquisition (narrow-window DIA)"
    )
