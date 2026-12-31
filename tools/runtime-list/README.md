# runtime-list publisher configuration (`clis.json`)

For the routine signing workflow, see `docs/runtime-list-signing.md`
(and `docs/runtime-list-signing.zh-TW.md` for the Traditional Chinese
version): revisions are proposed as file changes, reviewed as code, and
signed keyless by the workflow on `main`, with no person holding a key.

## Check the age of embedded versions

Run `python3 tools/runtime-list/freshness.py` in a checkout with full Git history.
It compares Linux x86_64 versions from the embedded floor, the public list
and the official stable feeds. Age counts whole days since Git recorded the
embedded version. CI fails when a newer release exists and that age exceeds
14 days, or when a vendor lookup fails. A missing live branch is displayed as
unavailable. Use `--live FILE` to inspect a saved envelope. This comparison
never authorizes a download.

## Routine signing inputs (`pins.json`, `deny.json`, `ci/`)

The workflow reads pins and deny entries only from committed files on
`main`, never from its inputs:

- `pins.json`: `{"pins": {"<runtime_id>": "<version>"}}`. A pin selects the
  version before any latest-channel lookup; archive rows are published only
  for a pinned version.
- `deny.json`: `{"deny": [...]}`. Each entry is a document deny object
  (`runtime_id`, optional `version`, optional `executable_sha256`) or the
  same deny string the publisher accepts on its command line.
- `ci/setup.sh`: wrapper the candidate probe runs as its setup command
  (`setup.sh <wefton-binary> --candidate-probe ...`); read-only.
- `ci/smoke.sh`: one `--version` check of the candidate binary, run with
  `RUNTIME_BINARY`, `RUNTIME_ID` and `RUNTIME_VERSION` in the environment.

The pipeline modes (`candidate`, `recheck`, `payload`, `envelope`) and both
scripts run locally in a dry-run mode that needs no token and prints what
would be signed and pushed:

```sh
python3 tools/runtime-list/pipeline.py candidate --current <list> \
  --floor <floor> --pins tools/runtime-list/pins.json \
  --deny-file tools/runtime-list/deny.json \
  --out out/candidate.json --dry-run
DRY_RUN=1 tools/runtime-list/ci/setup.sh target/release/wefton
DRY_RUN=1 tools/runtime-list/ci/smoke.sh
```

`tools/runtime-list/pipeline.py` reads this file. Each entry of `clis`
describes one CLI block; each entry of a block's `platforms` describes one
`(os, arch)` row the publisher may sign.

Block keys: `runtime_id`, `protocol_id`, `min_version`,
`vendor_evidence_kind` (`npm-registry-signature`, `meta-manifest-sha256`,
`https-archive-sha512`, `https-binary-sha512` or `none`), plus, for npm blocks, `npm_package`
(the umbrella package used for the `dist-tags.latest` lookup, e.g.
`@openai/codex`) and `npm_key`.

Platform keys: `os`, `arch`, `package_root`, `executable` (`relpath`),
`helpers`, and for npm blocks `npm_platform` (e.g. `linux-x64`). The signed
row records `npm_platform_version` as `<version>-<npm_platform>` (for
example `0.163.0-linux-x64`), which downstream admission checks expect to
start with `<version>-`.

## Per-platform npm package (optional)

Some vendors publish one npm package per platform instead of one package
with per-platform versions. A platform may then name its own package with
the optional `npm_package` key:

```json
{"os": "linux", "arch": "x86_64",
 "npm_package": "@github/copilot-linux-x64", "npm_platform": "linux-x64",
 "package_root": "package", "executable": {"relpath": "copilot"},
 "helpers": []}
```

When present, the publisher fetches the registry version document from
`<registry>/<platform npm_package>/<version>` (plain version, no platform
suffix) and verifies the npm registry signature over the message
`<platform npm_package>@<version>:<integrity>` — the same
`npm-registry-signature` evidence check used for single-package blocks.
`npm_platform` is still recorded in the row's `npm_platform_version`
(`<version>-<npm_platform>`), and the signed row additionally carries
`npm_package` naming the package the row was verified against. When absent,
the publisher keeps the old behavior: version document
`<registry>/<block npm_package>/<version>-<npm_platform>`, and the row
carries no `npm_package` key.

Notes:

- The block's `npm_package` is still used for the `dist-tags.latest`
  lookup, so a block using per-platform packages needs an umbrella package
  tracking the same version line (Copilot: `@github/copilot` tracks the
  same versions as `@github/copilot-linux-x64` and
  `@github/copilot-win32-x64`).
- Run outcomes for npm blocks carry the resolved registry `package` per
  platform, so a missing per-platform package shows up as a
  `metadata_failed` outcome naming that package, with no row signed.

## Reviewed https-archive blocks (google.agy, pi.pi)

An archive block carries the reviewed release metadata instead of registry
coordinates: `archive_version`, `archive_url`, `archive_sri` (a `sha512-`
integrity), `archive_member` (the tar member holding the executable), and
`archive_max_bytes` (the download bound). The values must match the
reviewed release entry the row claims. In the workflow an unpinned archive follows the vendor pointer
and requires confirmed observations of the same artifact. An explicit
pin must match the reviewed archive version.

The publisher downloads the archive (bounded by `archive_max_bytes`),
verifies the SRI, extracts the member, and measures its sha256. The
platform's `executable.relpath` must equal `archive_member`: the row
describes the measured member. Linux archive rows then run the same
candidate probe plus smoke as npm and meta rows, with the tarball and a
member manifest (`sri`, `member`) staged as vendor evidence; other
platforms are not signed by this publisher. The signed row records
`archive_sri`, `executable`, and `helpers`: every helper the platform
declares is extracted from the reviewed archive, path-checked, measured,
and rechecked around the probe, exactly as in npm rows (empty for agy;
pi carries `package.json`, which setup, the candidate probe, and launch
all require).

## Reviewed https-binary blocks (xai.grok)

A binary block carries the reviewed release metadata for a download
that already is the executable: `binary_version`, `binary_url`,
`binary_sri` (a `sha512-` integrity), and `binary_max_bytes` (the
download bound). The values must match the reviewed release entry the
row claims. Grok follows its unified 2.x pointer through the same observation
gate. An explicit pin must match the reviewed binary version.

The publisher downloads the binary (bounded by `binary_max_bytes`),
verifies the SRI, and measures its sha256. The download is checked as
strictly as an archive row: the size bound, the SHA-512, and the
`--version` smoke line. Linux binary rows then run the same candidate
probe plus smoke as archive rows, with the measured bytes and an SRI
manifest (`sri`) staged as vendor evidence; other platforms are not
signed by this publisher. The signed row records `archive_sri` (the
verified integrity of the downloaded bytes), `executable`, and
`helpers` (empty for grok).
