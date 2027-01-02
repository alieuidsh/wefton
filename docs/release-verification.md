# Check a downloaded release

[繁體中文](release-verification.zh-TW.md)

```sh
(cd "$(mktemp -d)" &&
  U=https://github.com/alieuidsh/wefton/releases/latest/download &&
  curl -fsSLO "$U/install.sh" && curl -fsSLO "$U/SHA256SUMS" &&
  sha256sum --check --ignore-missing SHA256SUMS &&
  sh install.sh)
```

This checks the installer against the published checksum and then runs it; the installer checks the Linux archive the same way. To pin the archive, end the last line with `sh install.sh --version v0.1.1)`. Follow the printed PATH step if needed, then run `wefton setup`.

## Verify the installer and archive before installing

Use this alternative in an empty directory with curl and the GitHub CLI. Set the version without the leading `v`. The commands download the release files, check their sums, verify the three build attestations against the release workflow and tag, then install only if every check passes.

```sh
VERSION='<version>' &&
A="wefton-$VERSION-x86_64-unknown-linux-gnu.tar.gz" &&
U="https://github.com/alieuidsh/wefton/releases/download/v$VERSION" &&
for F in SHA256SUMS install.sh runtime-list.json "$A"; do
    curl -q -fsSL --proto '=https' --proto-redir '=https' --max-time 300 --max-filesize 2147483648 -o "$F" "$U/$F" || exit 1
done &&
A_SUM=$(awk -v file="$A" '$2==file || $2=="*"file {print; n++} END {if (n!=1) exit 1}' SHA256SUMS) &&
I_SUM=$(awk -v file=install.sh '$2==file || $2=="*"file {print; n++} END {if (n!=1) exit 1}' SHA256SUMS) &&
R_SUM=$(awk -v file=runtime-list.json '$2==file || $2=="*"file {print; n++} END {if (n!=1) exit 1}' SHA256SUMS) &&
[ "$(printf '%s\n' "$A_SUM" "$I_SUM" "$R_SUM" | wc -l)" -eq 3 ] &&
printf '%s\n' "$A_SUM" "$I_SUM" "$R_SUM" | sha256sum --check --strict - &&
for F in "$A" install.sh runtime-list.json; do
    gh attestation verify "$F" -R alieuidsh/wefton --source-ref "refs/tags/v$VERSION" --deny-self-hosted-runners --signer-workflow alieuidsh/wefton/.github/workflows/release.yml || exit 1
done &&
sh install.sh --archive "$A" --sums SHA256SUMS
```

`<version>` is the version you meant to download; the source ref makes the check refuse a file built from anything but that version's tag. The checksum and attestation checks must pass for the archive, `install.sh` and `runtime-list.json` before you install.

After installing from the local archive, return to your Git project and run the entire command after `Next:`. If it starts with `export PATH=`, it already includes `wefton setup`.

Repository owners who run their own releases find the one-time setup in [the release checklist](release-checklist.md).
