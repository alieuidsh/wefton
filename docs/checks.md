# Project checks

**Who decides what is run?** On Linux, wefton looks for tests and tries them
offline. Pending and passing checks run on every report. The leader can add commands
to a task or change the project checks. You can describe what you want in
your own words. You do not need to know a test command.

Required project checks run in a sandbox. An unmet check holds promotion
unless the leader grants an applicable waiver. Hitting a resource limit
holds the report for the leader. Checks always run without network, even
in a project whose own network is open; a suite that needs the network
fails as a failed check.

## Task acceptance on Linux

Run `wefton task create --example` for a complete brief. Prefix each
command with `run:`.

```text
acceptance: run: grep -q hello README.md
acceptance: The greeting sounds friendly.
```

`task create` lists what will run. The second item goes to the reviewer
and is marked “not checked by running”. Give 1 to 5 items separated by
newlines or semicolons. Use 1 to 20 words per command, including the
program name. Quote spaces. Arguments pass directly to the program,
without shell expansion or pipelines. Use project check tools or
`grep`, `test`, `true`, `false`, `cmp` or `diff`. For more complex
checks use a repository script such as `run: sh check.sh`.

On Linux, `task create` tries the commands on the project's main commit.
A failure on main is fine. A pass is marked “was green before”.
Tasks created by dispatch or `agent ask` first run the commands at report time.
A report for a task with commands needs a commit. On each report the
host runs the commands on a private copy of the reported commit with
the project check sandbox, network restrictions and default time and
memory limits. No model quota is used. The worker cannot change these
commands. `task show` reports the pass count, commit and changes to
files named as arguments. A reviewer should examine edits to tests.

A failure returns the command, exit code and output tail to the worker
under the same round limit as required checks and reviews. Acceptance
must pass for promotion and cannot be waived. Have scripts exit 77 for
a missing tool, network access or key. The host also recognizes exits
126 and 127 and common network and authentication diagnostics. These
hold the task for the leader without charging a repair round. Fix the
environment and ask for a new report, or create a new brief with an
offline check that needs no keys.

## Detection

On Linux x86_64, `wefton setup` and the first `wefton project open` look
for these files and tools. Each project folder gets its own checks. For
example, `page/test.sh` and `server/Makefile` can both run, each in its
own folder. The scan visits up to 256 folders, four levels deep, and
keeps up to 20 checks. It skips hidden folders, dependencies and build
output. The opening answer names missing tools even when other checks can run.

A package with its own lock file uses that file. Otherwise a workspace
member shares the nearest parent lock. Wefton matches member folders
against `packages` in `pnpm-workspace.yaml` for pnpm or `workspaces` in
`package.json` for Yarn and Bun. The scan accepts up to 128 glob patterns
of 256 bytes each, including exclusions starting with `!`.
Without a `packages` key, pnpm includes all scanned descendants.

| What wefton finds | What it tries |
|---|---|
| A real test script in `package.json` | `npm test`, or `pnpm test`, `yarn test` or `bun run test` for the corresponding lock file |
| `test.sh` | `sh ./test.sh` |
| `Cargo.toml` | `cargo test --offline`, adding `--locked` for `Cargo.lock` |
| `go.mod` | `go test ./...` |
| `pom.xml` | `sh ./mvnw --offline test` with the wrapper, otherwise `mvn --offline test` |
| Gradle build or settings file | `sh ./gradlew --offline test` with the wrapper, otherwise `gradle --offline test` |
| A test target in a Makefile or justfile | `make test` or `just test` |
| CMake tests or a configured CTest file | CTest builds and tests the source, or runs configured tests. An empty suite fails. |
| .NET solution or test project | `dotnet test --no-restore` |
| Test script in `composer.json` | `composer test` |
| RSpec tests or configuration | `bundle exec rspec` with a Gemfile, otherwise `rspec` |
| Deno configuration or test files | `deno test --cached-only` |
| tox configuration, pytest configuration or Python tests | `tox`, `pytest` or `python3 -m unittest discover`, adding `-s tests` for a tests folder |

## The trial

Open and setup return without waiting for the tests. The runner uses a
private copy of the project's main commit, with the same offline sandbox,
time and memory limits as a report. Detected commands are required immediately.
While a trial is pending, the opening answer shows `not_tried`. A report
runs the check with its full budget even if the trial never finished.
Failures on main, missing prerequisites, network or key requirements
make a check optional unless explicitly required. Hitting a limit keeps
the check required. Checks left unfinished by the old short trial get
another try even on the same commit. Reopening on changed main retries
checks that failed.

The discovery result is information, never a message: it wakes nobody,
ends no wait and stays as no open point. It stands once, in plain words
with the command that sets a check, in the `project open` answer (the
`checksHint`), in `status` (the `checksNone` projects and the
`checksTrialPending` waits) and in the `task create` answer. A found
check that needs the leader's word asks there too, with the require
command below.

With no required project check, opening, each delivery and promotion
say so and show how to set one. The leader can turn
the request into one to three `acceptance: run:` lines, or ask the first
task to add a small test worth keeping. Without a required check or a
task command, `task create` says nothing will run, with the command
that sets checks, and work can start. Only a reviewer can check the
result. `task show` and `review promote` say what ran on the commit or
who reviewed it if nothing ran.

Use `wefton project checks show --project <id> --actor human:<name>` to
see the result under `checksTrial`.
The first reopen after a result also prints it. A project leader or
human can require a check explicitly:

```sh
wefton project checks require --project <id> --check <name> --actor <actor>
```

Use `human:<name>` for yourself or `agent:<leader-id>` for the active leader.
Only a human or the leader can require a check; a worker's own change can
never change the definitions. There are no prompts. The trial result
stands in `status` and the next open even if setup has already finished.

An explicit `--sandbox-checks <file>` is the person's own choice, so its
checks are required at once, with no trial.

## The `--sandbox-checks` file

A JSON object (at most 1 MiB) mapping check names to definitions. At most 20
checks; a name matches `^[a-z0-9-]{1,40}$`.

```json
{
  "lint": { "argv": ["sh", "./lint.sh"] },
  "suite": {
    "argv": ["sh", "./suite.sh"],
    "wall_s": 1800,
    "cpu_s": 900,
    "memory": "4g",
    "processes": 64,
    "write": "2g"
  }
}
```

- `argv` (required): the command. The first word must be an executable the
  sandbox provides: `sh` everywhere; on Linux x86_64 also the installed test tools above, including `python3`. Paths, flags that execute code (`-c` and
  friends) are refused. On Linux x86_64, a file can also use the installed Rust toolchain: `cargo test`, `cargo clippy`, `cargo fmt`, `cargo check` or
  `cargo xtask` (and `cargo nextest` when `cargo-nextest` stands in `/usr/bin` or `/bin`); `cargo clippy` and `cargo fmt` need their toolchain components
  too. Detection proposes under the same rule. The component binaries run only through their `cargo` subcommand, never as the first word. A refusal names
  the missing executable, where the sandbox looked, and the remedy; an unsupported executable names the supported set instead. A check of the project runs the
  project's own code in any case (`sh` scripts, `make`, `npm`, and the tests and build scripts of `cargo test` may start whatever they like), so the
  boundary is the sandbox (folders, network, environment), which is the same for all of them and is not touched here; the look at cargo's arguments is
  there to catch mistakes, not attacks.
- `cwd` selects a project subfolder for the check. The default is the root.
- `wall_s`: wall-clock seconds (default 1800).
- `cpu_s`: processor seconds (default 1800, following the wall clock).
- `memory`, `write`: size texts such as `512m`, `2g` (default: the project
  budget).
- `processes`: process count (default: the project budget).

Each check has its own limits; the upper bound is the project's limits
(`project limits show`), never a second table. A value above the budget is
clamped down where the check runs, and the enforced value is recorded with
the run. When a run hits a limit, the report names the limit, its number,
and the command, e.g. `could not finish: wall clock limit 1800 s reached; raise wall_s with: wefton project checks set --project <id> --file <file> --actor <actor>`.

Replace the definitions of an open project with:

```sh
wefton project checks set --project <id> --file <file> --actor <actor>
```

Only the leader or a human may set them; the change is audited and takes
effect from the next check on. Look at what is required with:

```sh
wefton project checks show --project <id>
```

If the current context already selects a project, you can omit `--project`.

## The five outcomes

Every check ends in one of five outcomes. Each holds promotion
differently, and each means something different for the worker, the rework
rounds, and the leader:

- `passed`: the command ran and exited 0. Nothing is held. The worker,
  the round count, and the leader are all unaffected.
- `failed`: the command ran and exited nonzero (or died by its own
  signal). Promotion is held (`required_checks_failed`). The check goes
  back to the worker as rework and spends one rework round of the
  policy's `review.max_rework_rounds`; past the last round the task is
  held instead. The leader is not notified; the worker owns the fix.
- `unfinished`: a limit stopped the run first — wall clock, processor
  time, memory, process count, or room to write. Promotion is held like
  a failure (`required_checks_unfinished`), but the worker gets no
  rework and no round is spent: the report names the limit, its number,
  and the exact command that raises it (`wefton project checks set
  --project <id> --file <file> --actor <actor>` for the check's own limit,
  `wefton project limits set ...` for the project budget).
- `unavailable`: the sandbox never started the command (a failing mount,
  a missing runner, a setup refusal). Promotion is held
  (`required_checks_unavailable`); the worker gets no rework and no
  round is spent. The leader gets one blocker message naming the checks
  and the three ways on: fix the sandbox or the check and have the
  worker report again, change the checks, or waive them for the task. A
  held report stays open to a new report.
- `not_run_here`: the project requires a Cargo target missing from the
  host toolchain. Precheck and report name the step and show
  `rustup target add <triple>`. The report is complete and review can
  proceed. Inbox and `review verify` show the promotion hold. Install
  the target and retry promotion, or have the leader pass
  `--no-check-reason "<text>"` to `review promote`. The gate still
  runs the other required checks and records the skipped check and
  the leader's reason.

## Refresh

Run the required checks on main and report how each came out (Linux
only); nothing is kept between runs:

```sh
wefton project checks refresh --project <id> --check <name> --actor <actor>
```

Omit `--check <name>` to run all required checks.

## A turn's scratch

A turn's own cargo home lives on scratch. Its size comes from the project's
limits too: `policy.limits.cargo_home` (`project limits set
cargo_home.worker=2g cargo_home.reviewer=2g`), 256m to 32g per role. When the
project sets none, a turn gets 512m with a kept target dir, 8g without.

## Reopening a project

`project open` on an open project never silently ignores an option:

- `--name` with another name renames the project (the answer lists it under
  `applied`).
- `--sandbox-checks` is refused with the replacing command (`project checks
  set ...`); `--owner-agent` with the leadership command (`leader acquire
  ...`); `--worktree` and `--evidence-dir` are fixed at open, and the refusal
  names the way out (copy the repo to the new path and open it there).
- Flags that repeat the stored values are affirmed quietly.
