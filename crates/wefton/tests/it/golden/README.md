# Installed CLI goldens

The Linux test binary reads the registry used by installed dispatch, including
groups hidden from global help. Registry help metadata supplies deeper actions
such as `project limits show`. Files mirror command words, so `project limits`
has `project/limits.json` and its `show` action has `project/limits/show.json`.
Missing and stale entries fail verification. The context and library groups use
`"volatile": "udb"`. Differences for those groups print a unified diff and let
the test pass. Missing files still fail. The current registry contains context and library
commands.

Each case invokes the Cargo-provided installed executable with an empty
environment apart from its fixed locale, timezone, executable search path,
temporary home and data location. Every invocation has fresh directories with
spaces in the path. The Linux build host must provide `git` and `diff`. Commands use fixed local
inputs and a fresh home. Requests requiring login reach their installed refusal.
The process runs without a network namespace, so the selected inputs must not
request network access.
The minimal inputs run without upstream accounts or project records. Commands
with missing prerequisites capture their installed refusal, and setup also
captures the login-terminal refusal. Each stream is a JSON string, preserving
the CLI's JSON and JSON Lines byte formatting along with its text output.

The sole output replacement is the invocation's absolute temporary root with
`<DATA>`, because each run gets a new root. Subpaths and all other bytes are
preserved. The initial captures contain no varying timestamps or random IDs.
The checked-in version and status snapshots come from a checkout-free remote
sync. When build metadata is embedded, comparison constructs the expected
source field from that metadata and checks the full output, including the
actual commit, description, tag or date.

On the Linux build host, `cargo test --offline --locked -p wefton --test it installed_cli_golden`
compares against the files. Set `WEFTON_GOLDEN=record` to rewrite the files with
the current outputs. Use the checkout-free remote source for the shared
fixtures so its version and status cases retain the portable source-less
expectation.
