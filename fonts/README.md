# Receipt fonts

Noto Sans Regular and Bold (static hinted TrueType, version 2.015) are unmodified files from the Noto Project Authors’ official [NotoSans-v2.015 release](https://github.com/notofonts/latin-greek-cyrillic/releases/tag/NotoSans-v2.015), dated 20 November 2024, release target `c4a321e123e4d4ff315f57f4e0adf294fe3a95be`. The official release API did not publish an asset digest; we recorded SHA-256 of the downloaded `NotoSans-v2.015.zip`: `0c34df072a3fa7efbb7cbf34950e1f971a4447cffe365d3a359e2d4089b958f5`.

| Release archive member | SHA-256 |
| --- | --- |
| `NotoSans/hinted/ttf/NotoSans-Regular.ttf` | `478c558ea716033cd60c03438f628dfa75694dcf6b5f6d505a2f05fd2b4f3823` |
| `NotoSans/hinted/ttf/NotoSans-Bold.ttf` | `1df075a380fc7cb898acf64c1f7b3b4dd780de3caa860178bf929de35817a913` |
| `OFL.txt` (copied as `OFL-NotoSans.txt`) | `cee9892f9f0cc8fe882c9e9537ee6a89621d86ee7ceaf70b02e2b2b1c25c061a` |

Copyright 2022 The Noto Project Authors. See the complete upstream [SIL Open Font License 1.1](OFL-NotoSans.txt), separate from the application's MIT license. The fonts are built into the application from these pinned copies; no font download or host font selection occurs at runtime. The PDF embeds only the used glyphs, retaining the upstream copyright.

The static table reader is `read-fonts` from the maintained [Fontations project](https://github.com/googlefonts/fontations), the parser underlying `skrifa`. Only static TrueType metadata is needed here, not a shaping or scaling engine. The former `ttf-parser` is explicitly excluded because [RUSTSEC-2026-0192](https://rustsec.org/advisories/RUSTSEC-2026-0192) identifies it as unmaintained; no advisory exception is introduced.
