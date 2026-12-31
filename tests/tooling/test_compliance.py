"""Regression tests for the CI evidence checker, using fictitious test fixtures."""
import runpy
import tempfile
import unittest
from pathlib import Path

checker = runpy.run_path(str(Path(__file__).resolve().parents[2] / "scripts/check-compliance.py"))


class EvidenceTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.file = Path(directory.name) / "fixture"

    def test_rust_requires_a_declared_passing_test(self):
        anchor = "fn rejects_partial()"
        self.file.write_text("#[test]\nfn rejects_partial() {}\n")
        passed = checker["passed_rust_tests"](
            "test rent::rejects_partial ... ok\ntest rent::not_run ... ignored\n"
        )
        self.assertEqual(passed, {"rejects_partial"})
        self.assertTrue(checker["valid_anchor"]("unit", self.file, anchor, passed))
        self.assertFalse(checker["valid_anchor"]("unit", self.file, anchor, set()))
        for text in ("// #[test]\n// fn rejects_partial() {}", "fn rejects_partial() {}",
                     "#[test]\n#[ignore]\nfn rejects_partial() {}"):
            with self.subTest(text=text):
                self.file.write_text(text)
                self.assertFalse(checker["valid_anchor"]("unit", self.file, anchor, passed))

    def test_shell_requires_an_assertion_not_a_comment(self):
        anchor = "Ce versement reçu : 200,00 €"
        self.file.write_text(f"# grep '{anchor}'\necho '{anchor}'\ngrep -q x file # {anchor}\n")
        self.assertFalse(checker["valid_anchor"]("backend", self.file, anchor, None))
        self.file.write_text(f"grep -Fq '{anchor}' file\n")
        self.assertTrue(checker["valid_anchor"]("backend", self.file, anchor, None))
        for invalid in ("", "  ", None):
            with self.subTest(invalid=invalid):
                self.assertFalse(checker["valid_anchor"]("backend", self.file, invalid, None))
