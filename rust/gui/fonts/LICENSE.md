# Bundled fonts and their licences

All fonts in this directory are licensed under the SIL Open Font License,
Version 1.1. The full licence text is in [`OFL.txt`](OFL.txt) next to this
file.

| File | Family | Copyright |
| --- | --- | --- |
| `NotoSansHebrew.ttf` | Noto Sans Hebrew | Copyright 2022 The Noto Project Authors |
| `NotoSansArabic.ttf` | Noto Sans Arabic | Copyright 2022 The Noto Project Authors |
| `NotoSansCJKsc-Regular.otf` | Noto Sans CJK SC | Copyright 2014-2021 Adobe (http://www.adobe.com/); Noto is a trademark of Google Inc. |

`NotoSansCJKsc-Regular.otf` is a pan-CJK face: the same file carries the
Simplified Chinese, Traditional Chinese, Japanese and Korean glyph sets, so a
Chinese, Japanese or Korean place name in a label never falls back to a tofu
box. It is appended after the Hebrew and Arabic faces in
`src/ui/theme.rs`.
