# Bundled font provenance

## Noto Color Emoji

- File: `noto-color-emoji.ttf`
- Upstream: `googlefonts/noto-emoji`
- Version: 2.051 (Unicode 17.0)
- Commit: `8998f5dd683424a73e2314a8c1f1e359c19e8742`
- SHA-256: `72a635cb3d2f3524c51620cdde406b217204e8a6a06c6a096ff8ed4b5fd6e27b`
- License: SIL Open Font License 1.1, included in `LICENSE-NOTO-COLOR-EMOJI.txt`

## Noto Sans TC (added by wefton, not upstream)

- File: `noto-sans-tc.otf`
- Upstream: the Noto Sans TC regular face (`NotoSansTC-Regular.otf`)
- SHA-256: `5bab0cb3c1cf89dde07c4a95a4054b195afbcfe784d69d75c340780712237537`
- License: SIL Open Font License 1.1, included in `noto-sans-tc.OFL.txt`

## Liberation faces (replaced by wefton, not upstream)

Upstream shipped Liberation 1.07.4 (GPL-2.0 with a font exception), which
this program does not link. The twelve faces below are Liberation 2.1.5
(SIL Open Font License 1.1), byte-identical to the `fonts-liberation`
`1:2.1.5-3build1` package files, kept under their upstream file names.
The Italic faces serve the oblique style slots. Family names are unchanged
(`Liberation Sans`, `Liberation Serif`, `Liberation Mono`).

- Files: `LiberationSans-Regular.ttf`, `LiberationSans-Bold.ttf`,
  `LiberationSans-Italic.ttf`, `LiberationSans-BoldItalic.ttf`,
  `LiberationSerif-Regular.ttf`, `LiberationSerif-Bold.ttf`,
  `LiberationSerif-Italic.ttf`, `LiberationSerif-BoldItalic.ttf`,
  `LiberationMono-Regular.ttf`, `LiberationMono-Bold.ttf`,
  `LiberationMono-Italic.ttf`, `LiberationMono-BoldItalic.ttf`
- Upstream: `liberationfonts`, release 2.1.5
- SHA-256: `075e71be4c58beda172ecb574a799308f04c3d054c6a5b7434954d3b0f1b28d8`
  (Sans Regular), `b72c65e551d653b54217ffad0d1454ce0657e4e8d4a28bcc79e0acd2598f4bf3`
  (Sans Bold), `4ccb79043bd3a6d131b5a53901abb21261b1417f6052b38a9fa9716a4e5a3d81`
  (Sans Italic), `64263238517af60213cdb469165fc7e9acd0c09c35f4155f924a379f97125a57`
  (Sans BoldItalic), `350f4ffd773cae53560c63dca3d89a5070595614fde12f772bf43feb63d81064`
  (Serif Regular), `bb033fae52dcbf67a55494a08829aaa788324624d72a195af7f93da3061c928f`
  (Serif Bold), `c1882fbb05e78537b9c39dad3c07c4f231c987a3747b20c8745737aed50cd488`
  (Serif Italic), `10ec0fa22bc6f12a239d600c051752884d155997aafd19ebc24c4f4a8d2b98d0`
  (Serif BoldItalic), `d18235f1e874771f4eaec3ddd6ddb4db849d334bdc6930c5c2185d9344834e62`
  (Mono Regular), `50464e64aaadea741fb9516748aee296d570439406be11d63df22294e77ba867`
  (Mono Bold), `35c3116d4366eb0e58494d8e432d4ee0c60c5735c7f775ffc096008bd2907c74`
  (Mono Italic), `291872531f0e8013df602c412fc570241860e41b1fa1b7972537c27a19024d4d`
  (Mono BoldItalic)
- License: SIL Open Font License 1.1 with Reserved Font Name Liberation,
  full text in `engine/licenses/LICENSE-LIBERATION`
- Package proof: `engine/licenses/liberation-2.1.5-SHA256SUMS.txt` (covers
  the twelve faces above plus the copyright file) and
  `engine/licenses/liberation-2.1.5-copyright.txt` (the Debian copyright
  file of `fonts-liberation 1:2.1.5-3build1`). Check with
  `grep '\.ttf$' engine/licenses/liberation-2.1.5-SHA256SUMS.txt |
  (cd <this folder> && sha256sum -c -)` (12 OK) and
  `sha256sum engine/licenses/liberation-2.1.5-copyright.txt`
  (`f32df582a2aab128c07b2f7e36e7b928dc5f6bd82657b905c04f91459f9e5cf9`).
