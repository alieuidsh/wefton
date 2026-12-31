# Signing a runtime-list revision

No person holds a signing key. Revisions are proposed as ordinary file
changes, reviewed as code, and signed by the project's signing workflow on
`main` with a keyless Sigstore attestation bound to that workflow's identity.
Anyone can check the result with the attestation record; no secret is needed.

## Propose

A revision is one or more committed file changes on a branch, opened as a
pull request against `main`:

- `tools/runtime-list/clis.json` — which vendor rows may be signed
  (reviewed release metadata; changing it changes what the bot may sign).
- `tools/runtime-list/pins.json` — `{"pins": {"<runtime_id>": "<version>"}}`.
  A pin selects one version before any latest-channel lookup; archive rows,
  which have no latest channel, are published only for a pinned version.
- `tools/runtime-list/deny.json` — `{"deny": [...]}`. Each entry refuses one
  exact candidate and is either a document deny object
  (`runtime_id`, optional `version`, optional `executable_sha256`) or the
  same deny string the publisher accepts on its command line.

List content therefore changes only through `main`. The workflow never takes
pins or deny entries from its inputs.

## Review

`main` requires review before merge, and the workflow re-checks everything
after merge:

- The `candidate` job (read-only) runs vendor CLIs inside the product's own
  candidate probe and smoke check, and writes the unsigned proposal.
- The `check` job (read-only) verifies the currently published list with the
  product verifier, then re-derives every new or changed row **without
  running vendor code**: evidence is re-downloaded and re-checked, and each
  row must come back byte-equal. A rewritten signed row or a deny set that
  differs from the committed file stops the run.
- `main` and the `runtime-list` branch forbid force pushes and deletion, so a
  published list can only move forward.

## Sign

Merging a list-source change to `main` (or the twice-weekly schedule, or
a manual dispatch with `force_renew`) runs the signing workflow, and only
that workflow can sign. The push trigger watches only the three list
sources above, so an urgent deny entry is signed right after it merges
instead of waiting for the schedule:

1. `attest` mints the workflow's short-lived identity and attests exactly the
   payload the `check` job approved — verified first by hash, and nothing
   from the repository runs in that job. The attestation is recorded with the
   repository, and the signature lands in the public transparency log.
2. `verify` assembles `{key_id, payload, bundle}` and accepts it only if the
   product verifier accepts it, including the release gate.
3. `publish`, the only job allowed to write, checks the hash once more and
   pushes just that file to the `runtime-list` branch, as
   `v1/runtime-list.json`: the one address of the list.

## What may never be published at `v1`

Released programs read `v1` for as long as they exist and cannot be taught
later. They leave out what they do not know and use the rest
(`crates/contracts/src/runtime_list/client.rs` lists each case), but any of
these makes every one of them refuse the whole list:

1. A deny row with a key other than `runtime_id`, `version` and
   `executable_sha256`, or with a `version` that is not one exact version.
2. A policy of a compiled runtime that differs from the compiled one.
3. A `schema` other than 1. A new format gets its own folder (`v2/`), and `v1`
   goes on being signed.
4. A block without `runtime_id` or without a `min_version` that is a version,
   also when its evidence kind is new, or a minimum lower than before.
5. A second row for one version and platform without a new key that explains it.

A condition that old programs must not pass over goes into a new `admission`
or evidence word, never into a new key beside `"admission": "signed"`.

The release then embeds the branch's list. To check what users get, see [Verify a list yourself](#verify-a-list-yourself).

The workflow file must never be renamed or moved: the verifier pins its
identity, and a rename would stop every new list from verifying.

## What an installed wefton does with the list

Each release embeds a signed runtime list for offline use. Setup and maintenance check [the live list](https://raw.githubusercontent.com/alieuidsh/wefton/runtime-list/v1/runtime-list.json) on the `runtime-list` branch. The project's GitHub Actions workflow signs routine updates through Sigstore and records them in a public log. wefton verifies the bundled evidence offline and keeps the highest verified sequence across workflow and Ed25519 signatures. Supply `--runtime-list-file <path>` to setup for an offline update, or use `WEFTON_RUNTIME_LIST_URL` to provide a signed list from another source. Linux `wefton doctor --no-canary` and `wefton status --json` report the source, sequence, and UTC expiry under `runtime_list`. They warn with `runtime_list_expiring` within 14 days. After expiry, new admissions return `runtime_list_expired`. Update wefton, rerun setup with network access, or pass a current signed list with `--runtime-list-file`. Previously admitted runtimes can still launch.

## Verify a list yourself

The project's GitHub Actions workflow signs routine runtime lists with Sigstore. Each `wefton-list-gha-1` envelope includes the base64 payload and its public-log attestation. wefton checks the Fulcio certificate at the Rekor v1 signing time, workflow identity on `main`, DSSE signature, subject digest, inclusion proof and signatures on the log entry and checkpoint offline. The caller and signer must both be the pinned workflow on `main`, triggered by `schedule`, `workflow_dispatch` or `push` on a GitHub-hosted runner.

wefton also accepts pinned Ed25519 signatures. For either format, each new sequence may advance by at most 1,000 from the highest accepted sequence (the compiled floor on first use). Validity must be positive and cannot exceed 90 days from issuance.

To independently verify the workflow attestation in `runtime-list.json`, use a fresh directory and preserve the exact payload bytes.

```sh
jq -er '.payload' runtime-list.json | base64 --decode > runtime-list.payload.json
jq -e '.bundle' runtime-list.json > bundle.sigstore.json
gh attestation verify runtime-list.payload.json -R alieuidsh/wefton --source-ref refs/heads/main --deny-self-hosted-runners --signer-workflow alieuidsh/wefton/.github/workflows/runtime-list.yml --bundle bundle.sigstore.json
```

For offline use with GitHub CLI, also supply `--custom-trusted-root trusted_root.jsonl` from a trusted `gh attestation trusted-root` export. wefton itself requires only the envelope. It cannot learn about revocations after the executable was built. This version requires a public Rekor entry but does not verify certificate transparency timestamps (SCTs).
