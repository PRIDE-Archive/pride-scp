import importlib.util
import io
import sys
import types
import unittest
from contextlib import redirect_stderr
from pathlib import Path

ROOT = Path(__file__).parents[1]
SCRIPT = ROOT / "python" / "stages" / "pride_scp_targeted_ollama.py"

# The argument parser does not need the PDF or HTTP libraries. Stub them when
# they are not installed so this test runs in the minimal CI environment.
for name in ("pymupdf", "requests"):
    if importlib.util.find_spec(name) is None:
        sys.modules.setdefault(name, types.ModuleType(name))

spec = importlib.util.spec_from_file_location("pride_scp_targeted_ollama", SCRIPT)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


class TargetedOllamaArgs(unittest.TestCase):
    def test_source_text_without_pdf_is_accepted(self):
        args = module.parse_args(["--source-text", "paper.txt"])
        self.assertIsNone(args.pdf)
        self.assertEqual(args.source_text, "paper.txt")

    def test_pdf_without_source_text_is_accepted(self):
        args = module.parse_args(["--pdf", "paper.pdf"])
        self.assertEqual(args.pdf, "paper.pdf")

    def test_missing_publication_input_is_rejected(self):
        with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            module.parse_args([])


if __name__ == "__main__":
    unittest.main()
