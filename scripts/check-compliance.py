#!/usr/bin/env python3
"""Check requirement traceability, not legal conformance or live source freshness."""
import argparse
import datetime
import json
import re
import shlex
from collections import Counter
from pathlib import Path
from urllib.parse import urlparse

ROOT = Path(__file__).resolve().parents[1]


def valid_anchor(suite, file, anchor, passing_tests):
    if not isinstance(anchor, str) or not anchor.strip() or anchor != anchor.strip():
        return False
    source = file.read_text(encoding="utf-8")
    if suite == "unit":
        function = re.fullmatch(r"fn ([a-zA-Z_]\w*)\(\)", anchor)
        if not function:
            return False
        # A comment, helper, ignored test or partial name is not a test declaration.
        declaration = rf"(?m)^[ \t]*#\[test\][ \t]*\n[ \t]*{re.escape(anchor)}[ \t]*\{{"
        if not re.search(declaration, source):
            return False
        return passing_tests is None or function[1] in passing_tests
    for line in source.splitlines():
        # Evidence must belong to an actual supported assertion, not a comment or echo.
        if anchor not in line or not re.match(r"^\s*(post|grep|assert_absent|\[\[)(?:\s|$)", line):
            continue
        try:
            tokens = shlex.split(line, comments=True)
        except ValueError:
            return False  # A malformed or multiline fragment cannot prove an assertion.
        if anchor in " ".join(tokens):
            return True
    return False


def passed_rust_tests(output):
    return {match.split("::")[-1] for match in
            re.findall(r"^test ([\w:]+) \.\.\. ok\s*$", output, re.MULTILINE)}


def check(root, manifest, passing_tests=None):
    reviewed_on = datetime.date.fromisoformat(manifest["reviewed_on"])
    if reviewed_on > datetime.date.today():
        raise SystemExit("Compliance review date cannot be in the future.")

    # A passing namesake in a different module must not satisfy a cited test.
    definitions = Counter(
        name for path in (root / "src").rglob("*.rs")
        for name in re.findall(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+(\w+)\s*\(",
                               path.read_text(encoding="utf-8"), flags=re.MULTILINE)
    )
    seen = set()
    tested = 0
    for requirement in manifest["requirements"]:
        identifier = requirement["id"]
        source = urlparse(requirement["source"])
        evidence = requirement["evidence"]
        status = requirement["status"]
        if not re.fullmatch(r"LEGAL-[A-Z]+-[0-9]{3}", identifier) or identifier in seen:
            raise SystemExit(f"Duplicate or invalid requirement identifier: {identifier}")
        seen.add(identifier)
        if source.scheme != "https" or source.hostname not in {
            "www.legifrance.gouv.fr", "www.service-public.gouv.fr", "www.anil.org"
        }:
            raise SystemExit(f"{identifier} needs a golden source URL.")
        if not requirement["requirement"].strip():
            raise SystemExit(f"{identifier} has no requirement description.")
        if status == "not-implemented":
            if evidence:
                raise SystemExit(f"{identifier} incorrectly claims test evidence.")
            print(f"{identifier}: not implemented")
            continue
        if status != "tested" or not evidence:
            raise SystemExit(f"{identifier}: tested rules require evidence.")
        for item in evidence:
            file = (root / item["file"]).resolve()
            suite = item["suite"]
            if not file.is_relative_to(root):
                raise SystemExit(f"{identifier}: evidence is outside the repository")
            relative = file.relative_to(root).as_posix()
            if suite == "unit":
                valid_file = relative.startswith("src/") and file.suffix == ".rs"
            elif suite == "backend":
                valid_file = relative in {
                    "tests/integration/smoke.sh", "tests/integration/charge-history.sh"
                }
            else:
                valid_file = False
            anchor = item.get("anchor")
            if suite == "unit" and isinstance(anchor, str):
                fn = re.fullmatch(r"fn ([a-zA-Z_]\w*)\(\)", anchor)
                if fn and definitions[fn[1]] != 1:
                    raise SystemExit(f"{identifier}: missing or ambiguous test name: {fn[1]}")
            if not valid_file or not file.is_file() or not valid_anchor(suite, file, anchor, passing_tests):
                raise SystemExit(f"{identifier}: missing test evidence in {relative}: {anchor!r}")
        tested += 1
        print(f"{identifier}: {len(evidence)} test references present")
    if not tested:
        raise SystemExit("At least one implemented requirement must have test evidence.")
    print(f"{tested} tested requirements linked; {len(seen) - tested} recorded gaps. This is not a legal conformance certificate.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--unit-results", type=Path, help="Actual Rust test-run output")
    args = parser.parse_args()
    passed = passed_rust_tests(args.unit_results.read_text()) if args.unit_results else None
    check(ROOT, json.loads((ROOT / "tests/compliance/requirements.json").read_text()), passed)
