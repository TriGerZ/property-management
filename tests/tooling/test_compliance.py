"""Regression tests for the CI evidence checker, using fictitious test fixtures."""
import datetime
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

    def test_passing_namesake_in_another_module_is_rejected(self):
        root = self.file.parent
        source = root / "src"
        source.mkdir()
        (source / "rent.rs").write_text("#[test]\nfn validates_rent() {}")
        (source / "other.rs").write_text("#[test]\nfn validates_rent() {}")
        manifest = {"reviewed_on": datetime.date.today().isoformat(), "requirements": [{
            "id": "LEGAL-TEST-001", "source": "https://www.anil.org/", "requirement": "Fixture",
            "status": "tested", "evidence": [
                {"suite": "unit", "file": "src/rent.rs", "anchor": "fn validates_rent()"}
            ],
        }]}
        with self.assertRaisesRegex(SystemExit, "ambiguous test name"):
            checker["check"](root, manifest, {"validates_rent"})

    def test_malformed_shell_fragment_cannot_be_evidence(self):
        self.file.write_text("grep -q 'partial amount\n")
        self.assertFalse(checker["valid_anchor"]("backend", self.file, "partial amount", None))

    def test_guide_and_register_must_cover_each_other(self):
        guide = "## 1. Entry\n| Requirement | Current app |\n| --- | --- |\n| Size | LEGAL-ROOM-001 |"
        registered = {"LEGAL-ROOM-001"}
        checker["check_guide"](guide, registered)
        for invalid in (guide + "\n| Another rule | Missing |",
                        guide + "\n## 3. Exit\n- Missing rule",
                        guide.replace("001", "002"), ""):
            with self.subTest(invalid=invalid), self.assertRaises(SystemExit):
                checker["check_guide"](invalid, registered)

    def test_rules_require_executed_unit_and_backend_evidence(self):
        root = self.file.parent
        (root / "src").mkdir()
        (root / "src/rule.rs").write_text("#[test]\nfn verifies_room() {}")
        rule = {"id": "LEGAL-ROOM-001", "source": "https://www.anil.org/",
                "requirement": "Room", "status": "tested", "evidence": []}
        manifest = {"reviewed_on": datetime.date.today().isoformat(), "requirements": [rule]}
        with self.assertRaisesRegex(SystemExit, "requires test evidence"):
            checker["check"](root, manifest)
        rule["evidence"] = [{"suite": "unit", "file": "src/rule.rs", "anchor": "fn verifies_room()"}]
        with self.assertRaisesRegex(SystemExit, "missing test evidence"):
            checker["check"](root, manifest, set())
        with self.assertRaisesRegex(SystemExit, "backend integration evidence"):
            checker["check"](root, manifest, {"verifies_room"})
        rule["status"] = "domain-only"
        with self.assertRaisesRegex(SystemExit, "requires test evidence"):
            checker["check"](root, manifest)
