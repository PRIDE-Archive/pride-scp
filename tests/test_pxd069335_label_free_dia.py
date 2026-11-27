from pathlib import Path
import csv


ROOT = Path(__file__).resolve().parents[1]
CANDIDATE = ROOT / "work" / "full105_candidate_stage_v2" / "PXD069335" / "PXD069335.sdrf.tsv"
V3_SNAPSHOT = ROOT / "data" / "snapshot" / "sdrf" / "PXD069335.sdrf.tsv"


def test_pxd069335_source_candidate_preserves_label_free_dia_evidence():
    with CANDIDATE.open(newline="", encoding="utf-8") as handle:
        rows = list(csv.DictReader(handle, delimiter="\t"))

    assert len(rows) == 125
    assert {row["comment[label]"] for row in rows} == {"label free sample"}
    assert {
        row["comment[proteomics data acquisition method]"]
        for row in rows
    } == {"NT=Data-independent acquisition;AC=PRIDE:0000628"}


def test_pxd069335_v3_snapshot_is_not_accepted_as_an_sdrf():
    # The V3 artifact is a one-line placeholder (`[ ]`), not a serialized SDRF.
    # It must not overwrite or stand in for the source-closed candidate above.
    assert V3_SNAPSHOT.read_text(encoding="utf-8") == "[ ]"
    assert "\t" not in V3_SNAPSHOT.read_text(encoding="utf-8")
