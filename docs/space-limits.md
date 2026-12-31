# Space limits (public)

Every agent sandbox runs under limits: memory, CPU, processes, and disk. This document describes what the code enforces and what `wefton project limits spaces` shows. Code identifiers stay in English in every translation.

## One way to start a sandbox

On Linux every sandbox starts through one scoped start path (`crates/isolation-backends/src/bwrap_scope.rs`, `Scope::detect` plus `wrap`), which cannot be called without limits: the launch is refused when no limits are set (`launch_limits_unavailable`). The same call also carries the product syscall filter (`SealedFilter`): no call can start a sandbox without limits and without the filter, and a launch whose filter cannot be made is refused (`sandbox_seccomp_unavailable`, `sandbox_user_scope_unavailable` when no scope answers). Check launches carry the scope, the limits and the filter like every other start. Short helpers get small fixed budgets instead of caller-chosen ones: probes use `ScopeLimits::probe` (1g memory, 128 processes), tool servers use `ScopeLimits::tool` (2g memory, 128 processes). The `xtask check-sandbox-limits` gate keeps it so: it refuses any literal `bwrap` construction or bwrap spawn request that is not sealed by the scoped path. A stand-in run test reads `/sys/fs/cgroup` while the run lives and asserts that every `bwrap` below the runner has `memory.max` and `pids.max` set and names `--seccomp` in its argv; the tool-server test reads `Seccomp: 2` on the live guest itself.

Two starts stay outside cgroup scopes on purpose: confined host `git` (process layer: namespaces plus the product filter handed over fd 9 plus prlimit caps of 4g address space, 4g file size and 120s CPU, but no scope, because the process layer cannot depend on the layer that owns scopes; fenced by the guard's must-contain and by the run test, which asserts its caps) and host media transcoding (`ffmpeg`). Both are documented exceptions, not oversight.

## What `spaces` says

`wefton project limits spaces --project <id> --space <agent-id> --json` answers in plain words:

- `running`: a sandbox is running now. `idle`: no sandbox is running now; the last turn's limits, its highest use, and its breaches follow. `never started since the limits update`: this agent has not started since the update.
- The last measured peaks (memory, processes, CPU time) are stored at the end of a turn (`finalMemoryPeak`, `finalPidsPeak`), so they are known afterwards. A closed turn with a successful final read says `no breach`; otherwise it names the breach count and the day of the latest one, or says the final read failed and breaches are not known.
- Every breach names the command that shows its space (`inspect wefton project limits spaces --space <id>`, JSON field `inspectCommand`). A turn that was stopped on a breach ends with the reason and the command: `last turn ended: disk over budget; inspect with ...`.

## Disk: what counts, warning, stop

The seat budget (`disk.worker` or `disk.reviewer`) counts its worktree, disk-backed scratch, and blocks held by open, unlinked files the seat owns. The kept Cargo build folder (`kept_builds`, Linux) counts toward the existing Cargo cache cap, bounded by the total cache cap and free disk reserve. For example, `wefton project limits set retention.build_cache_project_gb=16 --project <id> --actor <actor>` configures a 16 GiB project cap. The kept folder also has its own entry cap: `wefton project limits set retention.build_cache_project_entries=200000 --project <id> --actor <actor>` (default 100000).

The spaces view shows seat usage and the percentage of its budget used. It reports the build folder separately as `keptBuildCacheBytes` and `keptBuildEntries` in JSON. The configured `entries.worker` and `entries.reviewer` caps count seat entries only. Tmpfs scratch and home consume memory. Disk walks are bounded and can return a lower bound while counting. A hard link contributes its blocks once to disk usage.

Before launch, wefton refuses work already at its seat budget and names the measured use and the setting to raise. The kept build folder stays in place at launch. During the turn, the watch uses the first complete count as the starting size. Growth above the byte or entry cap stops the turn with a build-cache-specific reason. After the turn ends, the host checks that slot for up to five seconds. Worktree maintenance uses the same check. An unused slot is cleared when its measured usage exceeds the applicable cap. Slots containing mounts stay in place and maintenance records them.

At 80% of the seat budget the disk line warns (`live.diskNearBudget`). The supervisor stops a running turn at the seat byte or entry limit. The running watch uses combined physical growth for the host free-space floor, including the build folder and held-open blocks. The floor check before launch measures seats. Below 1 GiB free it stops the largest-growing space when it grew by at least 256 MiB, or the only space with an incomplete count. Otherwise new launches wait for free space.

A limit stop reports the resource, measured use, budget, and inspection and remedy commands to the leader. The spaces view shows the breach.

## CPU: keys, machine defaults, two levels

CPU is set per role in cores, halves allowed: `cpu.worker`, `cpu.reviewer` and `cpu.check` (0.5 to 64, like `6` or `6.5`), validated and shown like memory and disk, valid from the next launch. A check without a `cpu.check` value takes the value set for the role it runs for. The pool has a key of its own: `cpu.total` (1 to the number of threads, default the computed pool below).

The CPU pool is the larger of the logical CPU count minus two and a quarter of that count. Divide by eight unless the project sets `runner.maxConcurrent`, in which case divide by that setting. A worker gets 2 to 8 cores. Reviewers and checks get half, with a minimum of one. The memory share uses the same divisor on half the host RAM.

On Linux, the runner allows one concurrent turn per full 2 GiB of RAM, capped at the logical CPU count, then bounded to 4–64. For example, 16 GiB and eight threads give eight turns. The automatic count leaves each worker’s CPU and memory budget unchanged. Windows runs one turn at a time because a session holds the data folder.

Use `wefton settings show --project <id>` or `wefton runner status --project <id>` to see the count and its source. `wefton doctor` shows the machine default and project overrides. A person or leader can run `wefton settings set runner.maxConcurrent 12 --project <id> --actor <actor>` with any value from 1 to 100, or use `default` to restore automatic sizing. At capacity or below the free memory floor, queued turns start automatically once space and memory are available. Running turns continue.

All agents of one run share one systemd user slice of their own (`--slice=`, named from the data folder, so two installations never share one). The slice carries the pool as its CPU quota (threads minus the reserve, as computed), set before the first scope starts and again when the number changes. Every scope starts under it: turns, usage probes, project checks, the tier-2 parser.

Each scope carries only its CPU weight by role, so agents that contend split the pool by weight while one agent alone may use what is idle; the desktop always wins because every agent weight sits below the kernel default of 100. No scope has a quota of its own by default. When somebody has set `cpu.worker`, `cpu.reviewer` or `cpu.check`, that is a hard cap of that scope (CPU quota) beside the weight: a key that a person sets does what it says. Helpers (probes, tools) keep their fixed small budget. Where the kernel cannot share (Windows jobs), the per-agent rate stays hard.

When more than half of the CPU periods throttled in the last minute, `spaces` and `runner status` say exactly what bites. Throttled by its own cap, the line names that key and the command that raises it (`project limits set cpu.worker=<cores>`, `cpu.reviewer=<cores>`, or `cpu.check=<cores>`). Throttled by the slice, the line says all agents together use the N cores that wefton may take, with the key for the pool (`project limits set cpu.total=<cores>`). Never a command that does not lift the limit that bites.

Where no slice is possible (no CPU controller for the user), scopes run by weight only, and doctor says so in one line; nothing refuses to start for that.

## Memory: a review that may build

A reviewer resolves the small review default (2g), unless the review may build: when the project configures checks, a reviewer resolves the worker's memory default (6g) instead, since a build at 2g dies. An explicit `memory.reviewer` value still wins.

## A seal that fails is a failed probe

Version, schema and help probes run sealed: no scope or no filter, no probe. A sealing that fails is a failed probe with its cause (`the sandbox could not be limited`), never a crash; doctor and setup print these same words.
