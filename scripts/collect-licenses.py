#!/usr/bin/env python3
"""Package upstream notices from Cargo's actual release-build inputs, not a license catalog."""
import hashlib
import json
from pathlib import Path, PurePosixPath
import re
import shutil
import sys
import tarfile
import tomllib


# Include complete documents with these names, including nested native-code notices.
LICENSE_NAME = re.compile(r"^(licen[cs]es?|copying|unlicense)(?:$|[._-])", re.I)
NOTICE_NAME = re.compile(
    r"^(notice|copyright|authors?|contributors?|attributions?|patents?|readme|legal)"
    r"(?:$|[._-])", re.I
)
INLINE_NOTICE = re.compile(
    rb"(?im)^[ \t]*(?:(?://+|/\*+|\*+|#|;|--|<!--)\s*)?"
    rb"(?:copyright\b|\(c\)\s+\d{4}|SPDX-(?:License-Identifier|FileCopyrightText)\s*:|"
    rb"(?:licensed|distributed|released) under\b|permission is hereby granted\b)"
)


def read_toml(path):
    return tomllib.loads(path.read_text(encoding="utf-8"))


def collect_notices(source, destination, explicit_license=None, *, inline=True, exclude=()):
    """Preserve file bytes, relative paths and copyright owners without deduplication."""
    has_license = False
    count = 0
    explicit = (source / explicit_license).resolve() if explicit_license else None
    if explicit and (not explicit.is_relative_to(source) or not explicit.is_file()):
        raise ValueError(f"{source.name}: invalid declared license-file")
    for path in sorted(source.rglob("*")):
        if path.is_symlink() or not path.is_file():
            continue
        relative = path.relative_to(source)
        name = path.name
        if name in exclude:
            continue
        is_license = (bool(LICENSE_NAME.match(name)) or path == explicit
                      or any(part.lower() == "licenses" for part in relative.parts[:-1]))
        named = is_license or NOTICE_NAME.match(name)
        data = path.read_bytes() if named or inline else b""
        if not data:
            continue
        # The complete original file is retained when it contains an inline
        # notice. This avoids dropping multiline headers or native C attributions.
        if named and b"\x00" in data:
            raise ValueError(f"{source.name}: non-text legal document {relative}")
        if named or (b"\x00" not in data and INLINE_NOTICE.search(data)):
            target = destination / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(data)
            count += 1
            if is_license:
                has_license = True
    if not has_license:
        raise ValueError(f"{source.name}: no nonempty upstream license document; review the crate")
    return count


def verify_archive(manifest, registry, checksum, copied):
    """Tie both the resolved manifest and copied texts to Cargo.lock's exact .crate."""
    source = manifest.parent
    cache = registry.parent / "cache" / source.parent.name / f"{source.name}.crate"
    with cache.open("rb") as crate:
        digest = hashlib.file_digest(crate, "sha256").hexdigest()
    if digest != checksum:
        raise ValueError(f"{source.name}: Cargo archive checksum mismatch")
    with tarfile.open(cache, "r:gz") as archive:
        # Validate the normalized Cargo manifest and compare every selected file
        # byte-for-byte to the immutable crate package. Never extract the archive.
        for path in [manifest, *sorted(copied.rglob("*"))]:
            if not path.is_file():
                continue
            relative = manifest.name if path == manifest else path.relative_to(copied).as_posix()
            member = archive.getmember(str(PurePosixPath(source.name) / relative))
            if not member.isfile():
                raise ValueError(f"{source.name}: unexpected archive file {relative}")
            with archive.extractfile(member) as original:
                if original.read() != path.read_bytes():
                    raise ValueError(f"{source.name}: archived notice differs: {relative}")


def release_packages(messages, root, registry):
    paths = set()
    app_built = False
    completed = False
    for line in messages.read_text(encoding="utf-8").splitlines():
        if not line.startswith("{"):
            continue
        msg = json.loads(line)
        if msg["reason"] == "build-finished":
            completed = msg["success"]
        if msg["reason"] != "compiler-artifact":
            continue
        manifest = Path(msg["manifest_path"]).resolve(strict=True)
        if manifest == root / "Cargo.toml":
            app_built |= msg["target"]["name"] == "property-management" and bool(msg["executable"])
            continue
        if not manifest.is_relative_to(registry) or manifest.name != "Cargo.toml":
            raise ValueError(f"Unsupported dependency manifest: {manifest}")
        paths.add(manifest)
    if not completed or not app_built or not paths:
        raise ValueError("Missing complete release build or dependency artifacts")
    return sorted(paths)


def collect(messages, root, registry, sysroot, destination):
    lock = {
        (item["name"], item["version"]): item
        for item in read_toml(root / "Cargo.lock")["package"]
        if item.get("source") == "registry+https://github.com/rust-lang/crates.io-index"
    }
    destination.mkdir(parents=True, exist_ok=False)
    shutil.copyfile(root / "LICENSE", destination / "LICENSE")
    # The receipt fonts are application resources rather than Cargo packages.
    font_notices = destination / "receipt-fonts"
    font_notices.mkdir()
    for name in ("OFL-NotoSans.txt", "README.md"):
        shutil.copyfile(root / "fonts" / name, font_notices / name)
    rows = ["package\tversion\tSPDX expression\tcrate checksum (Cargo.lock)\tnotice files"]
    for manifest in release_packages(messages, root, registry):
        package = read_toml(manifest)["package"]
        key = (package["name"], package["version"])
        locked = lock.get(key)
        if not locked or not locked.get("checksum") or not (package.get("license") or package.get("license-file")):
            raise ValueError(f"{key}: expected a locked registry crate with a declared license")
        source = manifest.parent
        name = f"{key[0]}-{key[1]}"
        if source.name != name:
            raise ValueError(f"Unexpected registry package path for {key}")
        copied = destination / "rust-crates" / name
        count = collect_notices(source, copied, package.get("license-file"))
        verify_archive(manifest, registry, locked["checksum"], copied)
        declared = package.get("license") or f"license-file: {package['license-file']}"
        rows.append("\t".join((*key, declared, locked["checksum"], str(count))))
    # std and other libraries supplied by the Rust distribution can be linked
    # without appearing as Cargo packages. Keep its shipped license documents too.
    toolchain_docs = sysroot / "share" / "doc" / "rust"
    if not (toolchain_docs / "COPYRIGHT-library.html").is_file():
        raise ValueError("Rust standard library copyright report is missing")
    # Rust ships two reports: COPYRIGHT.html covers the entire toolchain,
    # whereas COPYRIGHT-library.html covers std. The compiler is not shipped.
    collect_notices(
        toolchain_docs, destination / "rust-toolchain", inline=False, exclude=("COPYRIGHT.html",)
    )
    (destination / "rust-packages.tsv").write_text("\n".join(rows) + "\n", encoding="utf-8")
    files = sorted(path for path in destination.rglob("*") if path.is_file())
    checksums = [
        f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.relative_to(destination).as_posix()}"
        for path in files
    ]
    (destination / "SHA256SUMS").write_text("\n".join(checksums) + "\n", encoding="utf-8")
    size = sum(path.stat().st_size for path in files)
    print(f"Packaged {len(files)} original notice/inventory files ({size} bytes) for {len(rows) - 1} Cargo packages")
    print("Rust library notices: " + ", ".join(str(item.relative_to(destination)) for item in files if item.is_relative_to(destination / "rust-toolchain")))
    for path in sorted(files, key=lambda item: item.stat().st_size, reverse=True)[:5]:
        print(f"  {path.stat().st_size:>10} bytes  {path.relative_to(destination)}")


if __name__ == "__main__":
    try:
        if len(sys.argv) != 6:
            raise ValueError("Usage: collect-licenses.py BUILD_JSON ROOT REGISTRY_SRC SYSROOT OUTPUT")
        collect(*(Path(arg).resolve() for arg in sys.argv[1:]))
    except (OSError, ValueError, KeyError) as error:
        raise SystemExit(f"License collection failed: {error}") from error
