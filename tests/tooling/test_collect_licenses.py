import hashlib
import importlib.util
import json
from pathlib import Path
import tempfile
import tarfile
import unittest

SPEC = importlib.util.spec_from_file_location(
    "collect_licenses", Path(__file__).resolve().parents[2] / "scripts" / "collect-licenses.py"
)
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


class LicenseCollectorTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.source = self.root / "registry" / "demo-1.0"
        self.source.mkdir(parents=True)
        self.output = self.root / "output"

    def test_preserves_original_license_and_nested_notices(self):
        (self.source / "LICENSE-MIT").write_bytes(b"Copyright Alice\nLicense text\n")
        (self.source / "LICENSE-APACHE").write_bytes(b"Different terms\n")
        native = self.source / "vendor"
        native.mkdir()
        (native / "NOTICE").write_bytes(b"Copyright Bob\n")
        (native / "source.c").write_bytes(b"/* Copyright Charlie\n * Attribution */\n")
        (native / "ordinary.c").write_text("int foo;\n")
        self.assertEqual(MODULE.collect_notices(self.source, self.output), 4)
        for relative in ("LICENSE-MIT", "LICENSE-APACHE", "vendor/NOTICE", "vendor/source.c"):
            self.assertEqual((self.source / relative).read_bytes(), (self.output / relative).read_bytes())
        self.assertFalse((self.output / "vendor/ordinary.c").exists())

    def test_reuse_license_directory(self):
        licenses = self.source / "LICENSES"
        licenses.mkdir()
        (licenses / "Apache-2.0.txt").write_text("Original license text")
        self.assertEqual(MODULE.collect_notices(self.source, self.output), 1)
        self.assertTrue((self.output / "LICENSES" / "Apache-2.0.txt").is_file())

    def test_requires_real_license_document(self):
        (self.source / "NOTICE").write_text("copyright someone")
        with self.assertRaisesRegex(ValueError, "no nonempty upstream license"):
            MODULE.collect_notices(self.source, self.output)

    def test_honors_declared_license_file(self):
        (self.source / "terms.txt").write_text("Copyright holder\nLicense terms\n")
        self.assertEqual(MODULE.collect_notices(self.source, self.output, "terms.txt"), 1)
        self.assertEqual((self.output / "terms.txt").read_bytes(), (self.source / "terms.txt").read_bytes())
        with self.assertRaisesRegex(ValueError, "invalid declared license-file"):
            MODULE.collect_notices(self.source, self.output, "../elsewhere")

    def test_archive_checksum_and_copied_notice_bytes(self):
        manifest = self.source / "Cargo.toml"
        manifest.write_text("[package]\nname = 'demo'\nversion = '1.0'\n")
        license_file = self.source / "LICENSE"
        license_file.write_text("Copyright Alice\nLicense terms\n")
        registry = self.root / "registry"
        cache = registry.parent / "cache" / self.source.parent.name
        cache.mkdir(parents=True)
        archive = cache / f"{self.source.name}.crate"
        with tarfile.open(archive, "w:gz") as tar:
            tar.add(self.source, arcname=self.source.name)
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        MODULE.collect_notices(self.source, self.output)
        MODULE.verify_archive(manifest, registry, digest, self.output)
        with self.assertRaisesRegex(ValueError, "checksum mismatch"):
            MODULE.verify_archive(manifest, registry, "0" * 64, self.output)
        (self.output / "LICENSE").write_text("Altered attribution")
        with self.assertRaisesRegex(ValueError, "archived notice differs"):
            MODULE.verify_archive(manifest, registry, digest, self.output)

    def test_artifacts_include_cached_packages_and_reject_incomplete_build(self):
        manifest = self.source / "Cargo.toml"
        manifest.touch()
        app = self.root / "Cargo.toml"
        app.touch()
        messages = self.root / "build.json"
        records = [
            {"reason": "compiler-artifact", "manifest_path": str(manifest), "fresh": True},
            {
                "reason": "compiler-artifact", "manifest_path": str(app),
                "target": {"name": "property-management"}, "executable": "/app/target/release/app",
            },
            {"reason": "build-finished", "success": True},
        ]
        messages.write_text("\n".join(map(json.dumps, records)))
        actual = MODULE.release_packages(messages, self.root, self.source.parent)
        self.assertEqual(actual, [manifest])
        messages.write_text("\n".join(map(json.dumps, records[:-1])))
        with self.assertRaisesRegex(ValueError, "Missing complete release build"):
            MODULE.release_packages(messages, self.root, self.source.parent)


if __name__ == "__main__":
    unittest.main()
