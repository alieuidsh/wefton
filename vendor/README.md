# Third-party engine sources

The browser engine is [Obscura](https://github.com/h4ckf0r0day/obscura.git)
0.2.9, vendored at upstream commit
`96b49561f5682443c560bd602829360d81b7b25f`
(merge of release v0.2.9, 2026-12-10). Nothing is downloaded: the tree below
`obscura/` is a subset of that commit, and the engine builds offline against
it (`engine/Cargo.toml`).

## What was copied

- The workspace manifest and licence: `Cargo.toml`, `LICENSE`.
- The crates the published program links: `obscura-browser`,
  `obscura-cdp`, `obscura-dom`, `obscura-js`, `obscura-net`,
  `obscura-render`, `obscura-ssrf`.
- Their vendored forks: `vendor/cosmic-text`, `vendor/taffy`.

Never copied: the facade `obscura`, the `cli`, `mcp` and `webgl` crates,
`test-support`, `vendor/wreq-util`, and the repository files around the code
(readme, docs, scripts, CI). See patch 01.

## Our changes

`patches/` holds our changes against the commit above, one file per reason.
See `PATCHES.md` for the complete patch inventory and the reason for each change. /
完整修補清單及每項變更的原因請參閱 `PATCHES.md`。
`pristine.sha256` holds the sha256 of every upstream file in scope (kept and
left-out alike), plus the hash of each binary file we added (a patch cannot
carry binary content) and a `D` line for every file we left out (quoting
their test fixtures would trip the upload scanner, so the hashes pin them
for auditors instead).

## How the test checks it

The `vendor` test of `xtask` (`cargo test -p xtask vendor`) copies
`obscura/` aside, deletes our added binaries there, reverse-applies every
patch (`git apply -R`, highest number first), and requires the result to be
exactly the kept upstream files with the `pristine.sha256` hashes. It also
requires every left-out (`D`) file to stay absent, every file of the live
tree to be either kept upstream, an added binary, or a new file one patch
creates, and every patch to have its reason in `PATCHES.md`. A hand edit of
the vendored tree without updating the patches fails the build's own test.

Regenerate after any upstream move with the same recipe: diff the upstream
commit against this tree (`git diff --no-index -M`), split by reason, and
rewrite the manifest. The tree must stay a pure subset plus the patches:
never edit a vendored file without a patch line that says why.
