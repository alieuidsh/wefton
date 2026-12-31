# For maintainers: making a release

## Package

Prepare the signed runtime list in the commit you will release. On Linux x86_64, use the Rust toolchain pinned in `rust-toolchain.toml`, a C compiler, `curl`, `gzip` and `git`.

1. Run `sh scripts/fetch-v8-inputs.sh vendor-v8` and apply the two environment exports it prints. The script checks the pinned archive and bindings before the build uses them.
2. Run `sh scripts/build-release.sh <commit> dist v<version>`. The script builds and packages an archive of that commit in a clean environment. It checks the program's version, commit, browser engine and signed-list sequence against the package inputs.
3. Publish the archive, `SHA256SUMS`, `runtime-list.json` and `install.sh` from `dist/` after reviewing the attested workflow output. For a development package, add `--without-browser` or use `--test-list <key> <pins>` with a test runtime list.

Test the packaging and install flow with `scripts/tests/install-packaging.sh`.

## Release checklist

1. Confirm the numeric repository and owner IDs in `crates/contracts/src/runtime_list/keyless/trust.rs` against `gh api repos/alieuidsh/wefton --jq '.id, .owner.id'`. Keep the repository name, workflow path and branch stable. A transfer or rename requires reviewing the pins and shipping a new executable.
2. Before release, use a network connection to compare the embedded Fulcio root, intermediate and Rekor v1 public key with `targets/trusted_root.json` at a reviewed commit of [sigstore/root-signing](https://github.com/sigstore/root-signing). The offline npm seed does not identify that commit. Record the upstream commit and SHA-256 of each decoded DER value in `trust.rs`. Check validity intervals and the Rekor log ID. If trust changes, update the pins, test a new attestation and ship a new release. The signing workflow must verify each envelope with the product before publishing. Keep the previous list on verification failure.
3. Dispatch `runtime-list.yml` or confirm the live list has more than 14 days left. Refresh the local remote-tracking branch and run `git show origin/runtime-list:v1/runtime-list.json > assets/runtime-list.envelope.json`, then commit that snapshot before building. Package that same snapshot. Packaging checks the embedded list and both numeric IDs in the staged executable. Leave the release assets in `SHA256SUMS` unchanged.
4. After publishing, record sequence N, dispatch the workflow with renewal enabled, then run setup or maintenance on an installed release. Check `wefton status --json` for `runtime_list` with source `fetched` and sequence N+1.

Older executables can use their verified cached or embedded list until expiry. If trust changes before users can upgrade, the offline standby Ed25519 key can sign a higher sequence on the same branch. Resume workflow signing from that sequence. Retire the original primary key when shipping the first release that embeds a list from the signing workflow.

## Rebuilding the V8 archive

The published program links the prebuilt rusty_v8 static archive pinned in `engine/rusty-v8-pins.txt`. To run it against modified V8 sources — for example a changed copy of the LGPL-2.1-or-later glibc-math code V8 vendors (see NOTICE) — rebuild V8 from source and relink:

1. Copy the v8 crate's sources to a writable folder (`cargo fetch` puts v8 150.4.0 in the cargo registry; the crate vendors the V8 tree, including `v8/third_party/glibc`) and replace `v8/third_party/glibc` with the modified copy.
2. Point the engine workspace at the copy with a `[patch]` section in `engine/Cargo.toml`:

```toml
[patch.crates-io]
v8 = { path = "/path/to/v8-150.4.0" }
```

3. With the network on (the build downloads its gn/ninja toolchain), Python and a C++ toolchain installed:

```sh
V8_FROM_SOURCE=1 cargo build --release --manifest-path engine/Cargo.toml
```

The v8 crate then builds V8 from source instead of using the prebuilt archive. Expect hours, not minutes; no promise that it is quick.
4. The resulting `wefton` links the modified copy.
