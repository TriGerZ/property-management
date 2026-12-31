"""Regression tests for the offline repository Markdown link check."""
import runpy
import unittest
from pathlib import Path

check = runpy.run_path(str(Path(__file__).resolve().parents[2] / "scripts/check-markdown-links.py"))["check"]


class MarkdownLinksTests(unittest.TestCase):
    def test_existing_paths_headings_and_encoded_links(self):
        markdown = {
            "README.md": """[guide](docs/guide.md#upgrade-to-02)
[second heading](docs/guide.md#upgrade-to-02-1)
[document](<docs/with space.md>)
![diagram](docs/image.png)
[folder](docs/)
[same](#welcome)
# Welcome
[ref]: docs/guide.md
""",
            "docs/guide.md": "## Upgrade to 0.2\n## Upgrade to 0.2\n[back](../README.md#%77elcome)",
            "docs/with space.md": "# A document",
        }
        self.assertEqual(check(markdown, set(markdown) | {"docs/image.png"}), [])

    def test_missing_targets_anchors_and_outside_repository(self):
        markdown = {
            "README.md": """[missing](missing.md)
[anchor](docs/guide.md#not-here)
[escape](../outside.md)
[ref]: missing.png
""",
            "docs/guide.md": "# Exists",
        }
        errors = check(markdown, set(markdown))
        self.assertEqual(len(errors), 4, errors)
        self.assertIn("missing Markdown anchor", errors[1])

    def test_external_links_examples_and_comments_are_not_requests(self):
        markdown = {"README.md": """[example](https://example.invalid/foo)
[mail](mailto:nobody@example.invalid)
<!-- [comment](missing.md) -->
\x60[inline example](missing.md)\x60
~~~md
[code example](missing.md)
~~~
    [indented example](missing.md)
"""}
        self.assertEqual(check(markdown, set(markdown)), [])

    def test_heading_emphasis_keeps_literal_identifier_underscores(self):
        markdown = {
            "README.md": """[emphasis](guide.md#run-tests)
[strong](guide.md#run-more-tests)
[identifier](guide.md#keep_some_value)
[code](guide.md#use-__init__)
[escaped](guide.md#keep-_name_)
""",
            "guide.md": """## Run _tests_
## Run __more tests__
## keep_some_value
## Use \x60__init__\x60
## Keep \\_name_
""",
        }
        self.assertEqual(check(markdown, set(markdown)), [])

    def test_escaped_balanced_and_encoded_parentheses_in_destinations(self):
        markdown = {
            "README.md": r"""[escaped](docs/file\(1\).md#intro)
[balanced](docs/file(1).md)
[encoded](docs/file%281%29.md)
[ref]: docs/file\(1\).md
""",
            "docs/file(1).md": "# Intro",
        }
        self.assertEqual(check(markdown, set(markdown)), [])
