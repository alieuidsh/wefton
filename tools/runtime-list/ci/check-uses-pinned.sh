#!/bin/sh
# Fails unless every `uses:` step in the workflow is pinned to a full 40-hex
# commit SHA that exactly matches the committed lock file, with an optional
# `# v<semver>` tag comment and nothing else. The `uses` key is recognised
# in every YAML spelling: plain (`uses:`), single- or double-quoted
# (`'uses':`, `"uses":`), a space before the colon (`uses :`), and flow
# mappings (`{uses: owner/repo@ref}`). Run from the repo root:
#   sh tools/runtime-list/ci/check-uses-pinned.sh [workflow] [lock]
set -eu

file="${1:-.github/workflows/runtime-list.yml}"
lock="${2:-tools/runtime-list/ci/action-pins.lock}"
fail=0
tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT INT TERM

# Any spelling of the `uses` key followed by a colon: plain, quoted, a
# space before the colon, or inside a flow mapping.
grep -nE '["'"'"']?uses["'"'"']?[[:space:]]*:' "$file" > "$tmp" || {
  echo "check-uses-pinned: no uses: lines in $file" >&2
  exit 1
}

# Every lock entry is "<action> <tag> <sha>": a malformed lock fails closed
# instead of letting a typo'd workflow through.
while IFS= read -r lockline; do
  case "$lockline" in ''|\#*) continue ;; esac
  tag=$(printf '%s' "$lockline" | awk '{print $2}')
  sha=$(printf '%s' "$lockline" | awk '{print $3}')
  fields=$(printf '%s' "$lockline" | awk '{print NF}')
  if [ "$fields" != 3 ] \
    || ! printf '%s' "$tag" | grep -Eq '^v[0-9]+(\.[0-9]+){0,2}$' \
    || ! printf '%s' "$sha" | grep -Eq '^[0-9a-f]{40}$'; then
    echo "check-uses-pinned: malformed lock entry: $lockline" >&2
    exit 1
  fi
done < "$lock"

while IFS= read -r line; do
  body=$(printf '%s' "$line" | sed -E 's/^[0-9]+://')
  case "$body" in
    *'{'*)
      # Flow mapping (e.g. `- {uses: owner/repo@ref}`): braces and commas
      # are syntax, not part of the reference, so blank them before the
      # same step parsing below. Anything beyond one plain `uses` value
      # (extra pairs, trailing text) still fails the checks that follow.
      body=$(printf '%s' "$body" | tr '{},' '   ' | sed -E 's/[[:space:]]+/ /g; s/[[:space:]]+$//')
      ;;
  esac
  if ! printf '%s' "$body" | grep -Eq '^[[:space:]]*-[[:space:]]*["'"'"']?uses["'"'"']?[[:space:]]*:[[:space:]]+[^[:space:]#]+'; then
    echo "check-uses-pinned: not a step uses: line: $line" >&2
    fail=1
    continue
  fi
  # The pinned reference: everything up to whitespace or '#'. Taking the
  # token (not the text after the last '@') refuses `@v5 # was @<sha>`
  # instead of reading the SHA out of the comment.
  ref=$(printf '%s' "$body" | sed -E 's/^[[:space:]]*-[[:space:]]*["'"'"']?uses["'"'"']?[[:space:]]*:[[:space:]]*([^[:space:]#]+).*/\1/')
  # Anything after the reference must be empty or exactly `# v<semver>`.
  # This refuses `@<sha>-floating`, short SHAs with trailing text, and tags.
  rest=$(printf '%s' "$body" | sed -E 's/^[[:space:]]*-[[:space:]]*["'"'"']?uses["'"'"']?[[:space:]]*:[[:space:]]*[^[:space:]#]+(.*)/\1/')
  if [ -n "$rest" ] && ! printf '%s' "$rest" | grep -Eq '^ # v[0-9]+(\.[0-9]+){0,2}$'; then
    echo "check-uses-pinned: trailing text after the pin (want only '# v<semver>'): $line" >&2
    fail=1
    continue
  fi
  if ! printf '%s' "$ref" | grep -Eq '^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+(/[A-Za-z0-9_.-]+)?@[0-9a-f]{40}$'; then
    echo "check-uses-pinned: not an owner/repo[/path]@40-hex-SHA pin: $line" >&2
    fail=1
    continue
  fi
  action=$(printf '%s' "$ref" | sed 's/@[0-9a-f]*$//')
  sha=$(printf '%s' "$ref" | sed 's/^.*@//')
  entry=$(awk -v a="$action" -v s="$sha" '$1 == a && $3 == s {print}' "$lock")
  if [ -z "$entry" ]; then
    echo "check-uses-pinned: pin is not in $lock: $line" >&2
    fail=1
    continue
  fi
  tag=$(printf '%s' "$entry" | awk '{print $2}')
  if [ -n "$rest" ] && [ "$rest" != " # $tag" ]; then
    echo "check-uses-pinned: tag comment does not match $lock ($tag): $line" >&2
    fail=1
  fi
done < "$tmp"
exit "$fail"
