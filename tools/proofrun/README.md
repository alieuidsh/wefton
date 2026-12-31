# One unattended run

Run from a clean checkout on **a disposable Linux test account**, with a working
systemd user manager, Git, bubblewrap, Python 3.11 or newer, prlimit and pidfds.
Keep the account awake for the experiment. No other project or vendor activity
should run under this account. The plain CLIs have access to its home and network.
Do not use a personal machine. Do not put the test account's files in the report.

## Live

Install wefton normally first. Set up the two native Linux programs, Codex and
Muse, with the test account's normal subscription sign-ins. Use the same home
as the vendor CLIs. Check that both runtime rows are READY, the model catalog
offers the selected native ids, the sandbox allows the test repository and
CLI auto-updates are off. Use a new output folder beside the checkout.
The sole command that starts spending turns is

```sh
python3 -B tools/proofrun/proofrun.py live "$HOME/toolroom-run"
```

The harness takes both executables from the installed runtime registry. Use
`--data PATH` for a nondefault wefton data directory, `--wefton PATH` for a
specific installation, and `--codex-model ID --muse-model ID` if the catalog
differs. Use these options on the dry command to see the corresponding choices.

```sh
python3 -B tools/proofrun/proofrun.py dry
```

Allow up to 33 Codex turns and 17 Muse turns in all. Wefton gets project
turn budgets of 18 and 10. The plain script caps calls at 15 and 7. Each
turn has eight minutes. Each road has three hours including waiting and
shutdown. Grading has ten minutes. A turn can contain many
billable requests. The harness does not limit tokens or spend within a turn.

## Offline drill

Use the debug test-runtime build of this checkout. Build offline with the
workspace dependencies already present. No vendor installation is needed.

```sh
cargo build --offline --locked -p wefton --bin wefton --features test-runtime
python3 -B tools/proofrun/proofrun.py drill target/toolroom-drill --wefton target/debug/wefton
PROOFRUN_PUBLIC=target/toolroom-drill/public python3 -B tools/proofrun/test_proofrun.py -v
```

This uses the drill rig's bootstrap in a new temporary home inside the run.
The test runtime evidence and empty account files are fixtures. The driver
adapts the repository's rehearsal_vendor.py and Muse event capture. Wefton
opens the actual repository and uses a real user service and bubblewrap.
Its reviewer uses the rig's single Codex runtime. The plain reviewer speaks
Muse's file and JSON protocol. The drill runs in seconds instead of minutes
at quota reset, sends a failed turn to the real wefton quota handler and
requires actual recovery. The drill captures the digest of a fresh marker
before interruption and checks its presence in the submitted commit. Both reviewers check the scheduling mistake.
Some plausible wrong answers pass review on purpose. Never cite drill
prices, timing or accuracy as real vendor performance.

## Protocol

Before either road, the controller draws the order and publishes plan.json
with the exact six briefs, revision, binary hashes, caps, interruptions and
scoring. The original CC0 project is generated locally. Each task starts from
the same starter files. A leader submits all six and a fixed script hands
them out in order, one at a time. Wefton gets a fresh worker seat per task
and a reviewer seat. Its normal review and rework mechanisms apply. Direct
reports without a review request get an explicit review assignment.
B gets a separate repository per task, one codex exec, one read-only
muse exec review of the diff, and a single repair on FAIL. B snapshots
uncommitted edits with Git. A worker is asked to commit on both roads.
The end point is a reviewed solution commit, before integration.

* On charges the controller pins the active CLI and user-service runner,
  checks the identities again, and ends both with SIGKILL via pidfds.
  The installed wefton service handles its own crash recovery. The plain
  controller repeats its interrupted stage in a new service.
* On stock it stops and starts the project's runner through the installed
  CLI. On B it stops the dedicated transient user service and starts the
  interrupted stage again. This simulates a user-service restart. The kernel keeps running. If either target cannot be identified, the run is incomplete.
* Before holds, absent an observed natural quota refusal, an external
  stand-in rejects the live handoff for 20 minutes on each road. It never
  modifies an installed binary or wefton's quota records. This exercises
  the admission script. The drill also exercises wefton's native quota
  recovery using its fixture. The controller watches wefton runner status
  and recognizes explicit UTC reset messages from plain calls. Unknown
  refusals are not assigned invented reset times. No hold is cleared by hand.

After both roads, the controller extracts each submitted blob by commit
and checks its scope. It runs each case in a fresh offline sandbox with
time, memory and output caps. No answer key or controller files are mounted.
The small optimization cases use exhaustive independent oracles. A wrong
result, exception, timeout or change out of scope cannot pass. Case zero is
public. Further cases are held back. Testing stops at three failures per task.

A duplicate means extra commits to the requested file beyond the allowed
solution and repairs, or repeated delivery. An interrupted attempt with no
commit consumes an attempt but does not by itself count as a duplicate.
An unresolved task is counted as needing help. Actual operator restarts
are separate. One comparison cannot establish long-term reliability.

## Evidence and recovery

Publish **only the public directory**. It contains RESULT.md, result.json,
log.jsonl, timeline.svg and plan.json. The log records the controller's
actions, ids, observed transitions, outcomes and measurements. It excludes
raw prompts from vendors, findings, stderr, environment and account data.
The sibling folders include private working copies and program state.
A same-user log can be rewritten. The hashes help check correspondence
between artifacts and do not attest to their author.

Turn counts refer to recorded attempts. A uses wefton usage report grouped
by runtime. B reads Codex completion usage and Muse run_usage model rows.
Incomplete or estimated token totals stay unknown. A weekly share requires
two fresh observations of the same window from wefton usage status in
a dedicated idle account. A reset, stale snapshot or missing reading leaves
it unknown. The percentage is the change in reported percentage points.

If the **recorder** itself was stopped, repeat the invocation with `resume`
in place of `live` or `drill` and the same directory and executable options.
A lock excludes competing recorders. Completed roads and deliveries are
reused. Wefton receives stable request ids. B keeps each call claim and
outcome separately. An ambiguous claim without a live service or result
is left unresolved. A resumed comparison is marked assisted. Exit 1 means
the protocol did not finish cleanly. Read the public log even on failure.
