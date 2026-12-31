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


def check_guide(guide, registered):
    """Keep the requirements tables and departure bullets linked in both directions."""
    documented = set()
    section = None
    for number, line in enumerate(guide.splitlines(), 1):
        if line.startswith("## "):
            section = line.split()[1]
        if section not in {"1.", "2.", "3."}:
            continue
        identifiers = set(re.findall(r"LEGAL-[A-Z]+-[0-9]{3}\b", line))
        row = line.startswith("| ") and not line.startswith(("| Requirement |", "| ---"))
        if (row or line.startswith("- ")) and not identifiers:
            raise SystemExit(f"Obligation on line {number} has no requirement ID.")
        documented.update(identifiers)
    if documented != registered:
        raise SystemExit(f"Guide and register disagree: {sorted(documented ^ registered)}")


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
        if status != "tested" or not evidence:
            raise SystemExit(f"{identifier}: every rule requires test evidence.")
        if not any(item["suite"] == "unit" for item in evidence):
            raise SystemExit(f"{identifier}: a passing Rust test is required.")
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
        if not any(item["suite"] == "backend" for item in evidence):
            raise SystemExit(f"{identifier}: backend integration evidence is required.")
        print(f"{identifier}: {status}, {len(evidence)} test references present")
    if not seen:
        raise SystemExit("Empty requirements register.")
    check_guide((root / "docs/landlord-obligations.md").read_text(encoding="utf-8"), seen)
    print(f"{len(seen)} rules with unit and backend evidence. No certification of compliance.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--unit-results", type=Path, help="Actual Rust test-run output")
    args = parser.parse_args()
    passed = passed_rust_tests(args.unit_results.read_text()) if args.unit_results else None
    check(ROOT, json.loads((ROOT / "tests/compliance/requirements.json").read_text()), passed)
