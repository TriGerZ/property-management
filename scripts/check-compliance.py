#!/usr/bin/env python3
"""Check requirement traceability, not legal conformance or live source freshness."""
import datetime
import json
import re
from pathlib import Path
from urllib.parse import urlparse

ROOT = Path(__file__).resolve().parents[1]
manifest = json.loads((ROOT / "tests/compliance/requirements.json").read_text())
reviewed_on = datetime.date.fromisoformat(manifest["reviewed_on"])
if reviewed_on > datetime.date.today():
    raise SystemExit("Compliance review date cannot be in the future.")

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
        file = (ROOT / item["file"]).resolve()
        suite = item["suite"]
        relative = file.relative_to(ROOT).as_posix()
        if suite == "unit":
            valid_file = relative.startswith("src/") and file.suffix == ".rs"
        elif suite == "backend":
            valid_file = relative in {
                "tests/integration/smoke.sh", "tests/integration/charge-history.sh"
            }
        else:
            valid_file = False
        if not valid_file or item["anchor"] not in file.read_text():
            raise SystemExit(f"{identifier}: missing active test evidence {relative}: {item['anchor']}")
    tested += 1
    print(f"{identifier}: {len(evidence)} test references present")
if not tested:
    raise SystemExit("At least one implemented requirement must have test evidence.")
print(f"{tested} tested requirements linked; {len(seen) - tested} recorded gaps. This is not a legal conformance certificate.")
