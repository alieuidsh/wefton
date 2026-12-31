# Linux Cargo target retention

Worker launches for Rust worktrees bind a private on-disk target at
`$CARGO_TARGET_DIR`. The host keeps it below `cargo-targets` in the data
directory. A cache key includes the project ID, the worktree path, the
directory's filesystem identity, and a durable generation marker
(`.wefton-target-generation`) stored inside the worktree, so a worktree
recreated at the same path never inherits the previous worktree's cache.
Verification checks use the disposable copy's identity so they cannot reuse
a worker's build artifacts. Before launching a cross-target check, precheck
requires at least 2 GiB free in each of the sandbox’s write folders.

`CARGO_HOME` and `TMPDIR` are in a scratch folder on the disk, under `scratch`
in the data directory: private (0700), made fresh for each turn or check of one
space, and mounted at `/tmp/wefton-cargo`. It has no size of its own; it counts
in the disk budget of its space. It is removed when the turn or check is
closed. A folder left by a killed host is removed by the next sandbox start or
cache cleanup, once no process has it mounted. A start gives the leftovers two
seconds; the rest goes on in the background. Removal and counting walk by folder
descriptors, so no depth of folders stops them; what still stays (another user's,
a mount) is noted in `scratch/left.log`. It is not mounted `noexec`:
build scripts and tests run from it when no kept target is bound.

The other memory folders of a sandbox are not replaced: `/tmp` of a turn or
tool server (at most half of the memory, counted in its memory cap) takes the
temporary files of tools that are not Rust builds, and everything else that is
a tmpfs is either a read-only mask or holds only a runtime's session or probe
files.

Cache preparation waits on the cache lock under the launching caller's
remaining deadline and cancellation, never a fresh budget. Before a check
opens its gate, the owner verifies the live guest mount against the pinned
target directory and refuses the launch on any mismatch.

Preview the manual worktrees pass with
`wefton maintenance --project <id> --actor human:you --only worktrees --json --dry-run`;
replace `<id>` with your project ID and use your own actor. The runner leaves these
targets alone. Running the command without `--dry-run` removes unleased targets whose
worktrees are gone, targets larger than 4 GiB, and
the oldest targets above a combined 24 GiB retention budget for the data
directory. When it removes targets the pass lists their paths in `cargoTargetsRemoved`.
Caches owned by other projects stay on disk and stay in the accounting;
the pass reports any retained over-budget bytes in
`cargoTargetsDeferredBytes`. Run maintenance for each project to evict
targets owned by that project. Accounting charges the larger of file
length and allocated space.

These thresholds apply at maintenance time. Active builds can exceed them,
and eviction resumes once the sandbox releases the target lease. Caches
contain regenerable build output and require no idle service.

## 清理 Linux Cargo 快取

請先確認專案編號與身分，再執行
`wefton maintenance --project <id> --actor human:you --only worktrees --json`。
將 `<id>` 和 `human:you` 換成實際值。這會清理沒有租用中的快取，包含工作樹已移除、
個別超過 4 GiB 或合計超過 24 GiB 時最舊的快取。執行中的建置可以暫時超過上限。
其他專案的快取仍計入總量，但須在各自的專案清理。請查看 `cargoTargetsRemoved`
與 `cargoTargetsDeferredBytes`，確認移除路徑和仍超額的位元組數。
