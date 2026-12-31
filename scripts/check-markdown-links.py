#!/usr/bin/env python3
"""Check repository-local Markdown links without requesting any external URL."""
import posixpath
import re
import subprocess
from collections import Counter
from pathlib import Path
from urllib.parse import unquote, urlsplit

ROOT = Path(__file__).resolve().parents[1]
# Inline links/images and reference destinations; angle brackets allow spaces.
DESTINATION = r"(?:<([^>\n]+)>|((?:\\.|[^\s()\\]|\([^()\n]*\))+))"
INLINE = re.compile(r"(?<!\\)\]\(\s*" + DESTINATION + r"(?:\s+['\"][^'\"]*['\"])?\s*\)")
REFERENCE = re.compile(r"^ {0,3}\[[^\]]+\]:\s*" + DESTINATION)
FENCE = re.compile(r"^ {0,3}(\x60{3,}|~{3,})")
CODE = re.compile(r"(\x60+).*?\1")


def visible_lines(source):
    fence = None
    source = re.sub(r"<!--.*?-->", lambda match: "\n" * match[0].count("\n"), source, flags=re.DOTALL)
    for number, line in enumerate(source.splitlines(), 1):
        marker = FENCE.match(line)
        if marker:
            if fence is None:
                fence = marker[1]
            elif marker[1][0] == fence[0] and len(marker[1]) >= len(fence) and not line[marker.end():].strip():
                fence = None
            continue
        if fence is None and not line.startswith(("    ", "\t")):
            yield number, line


def destinations(source):
    for number, line in visible_lines(source):
        # Ignore links displayed as literal inline code.
        line = CODE.sub("", line)
        for link in INLINE.finditer(line):
            yield number, link[1] or link[2]
        reference = REFERENCE.match(line)
        if reference:
            yield number, reference[1] or reference[2]


def anchors(source):
    used = Counter()
    result = set()
    for _, line in visible_lines(source):
        heading = re.match(r"^ {0,3}#{1,6}\s+(.*?)(?:\s+#+)?\s*$", line)
        if heading:
            label = re.sub(r"!?\[([^\]]+)\]\([^)]+\)", r"\1", heading[1]).lower()
            # Strip simple Markdown underscore emphasis, but keep identifier underscores
            # and underscores inside code spans as literal heading text.
            parts = re.split(r"(\x60+[^\x60]+\x60+)", label)
            for index in range(0, len(parts), 2):
                parts[index] = re.sub(r"(?<![\w\\])(_{1,2})(?=\S)([^_\n]+?)(?<=\S)\1(?!\w)",
                                      r"\2", parts[index])
            label = "".join(parts)
            slug = re.sub(r"[^\w -]", "", label).replace(" ", "-")
            suffix = used[slug]
            used[slug] += 1
            candidate = f"{slug}-{suffix}" if suffix else slug
            while candidate in result:
                suffix += 1
                candidate = f"{slug}-{suffix}"
            result.add(candidate)
        result.update(re.findall(r'<(?:a|span)\b[^>]*\b(?:id|name)=["\']([^"\']+)["\']', line))
    return result


def check(markdown, tracked):
    problems = []
    directories = {posixpath.dirname(path) for path in tracked}
    directories.update(
        "/".join(path.split("/")[:depth])
        for path in tracked for depth in range(1, len(path.split("/")))
    )
    for source, contents in sorted(markdown.items()):
        for number, destination in destinations(contents):
            # CommonMark allows escaping parentheses in link destinations.
            url = urlsplit(re.sub(r"\\([()])", r"\1", destination))
            if url.scheme or url.netloc or url.path.startswith("/"):
                continue  # External and root-relative web URLs are outside this check's scope.
            relative = unquote(url.path)
            target = posixpath.normpath(posixpath.join(posixpath.dirname(source), relative)) if relative else source
            if target == ".." or target.startswith("../") or (
                target not in tracked and target not in directories and target != "."
            ):
                problems.append(f"{source}:{number}: missing local target {destination!r}")
            elif url.fragment and target in markdown and unquote(url.fragment) not in anchors(markdown[target]):
                problems.append(f"{source}:{number}: missing Markdown anchor {destination!r}")
    return problems


def main():
    tracked = set(subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT).decode().split("\0")) - {""}
    missing = [path for path in tracked if not (ROOT / path).exists()]
    if missing:
        raise SystemExit("Missing tracked files: " + ", ".join(sorted(missing)))
    markdown = {path: (ROOT / path).read_text(encoding="utf-8")
                for path in tracked if path.lower().endswith(".md")}
    errors = check(markdown, tracked)
    if errors:
        raise SystemExit("\n".join(errors))
    print(f"Checked relative links in {len(markdown)} tracked Markdown files.")


if __name__ == "__main__":
    main()
