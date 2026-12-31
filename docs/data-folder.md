# What wefton keeps in its data folder

[繁體中文](data-folder.zh-TW.md)

The data folder is `~/.local/share/wefton` on Linux unless you chose another. This is everything wefton makes at its top level. A name appears only once something needs it.

## When space runs out

Ordinary writes can release the 1 MiB in `.disk-reserve`. Only `status`, `inbox`, `maintenance`, `task close` and `runner stop` can release the extra 1 MiB in `.disk-recovery`. On Linux, `.disk-inodes/` holds empty files that free up file slots even if the disk still has room for bytes. Once you free space, wefton rebuilds the reserves. If a command reports a saved change with an audit entry pending, run `wefton status` after freeing space to finish the log entry.

## Seat folders

If a worker's seat folder is missing, the next assignment recreates it from the project's current main branch. The command warns that uncommitted changes kept only in the missing folder may have been lost. If a report or handover records work that lived only in the missing folder, the command names the affected task and how to continue without that work.

An ordinary refresh replaces the previous clean clone in one `.replaced-<name>` folder without a notice. If a refresh is interrupted, the next use keeps at most one leftover folder (`.kept-<name>`) beside the seat (a newer leftover replaces the older one) and reports its location once in the leader inbox. Unlanded or uncommitted work from an old seat is kept and reported. If that inbox is full, the notice waits for room and is retried on a later seat use. Unrelated neighbouring folders are left untouched.

Use `wefton maintenance --only cleanup --kind worktree --project <id> --actor human:<name> --dry-run` to preview removal of retired linked Git worktrees. The preview excludes independent copies, worktrees with uncommitted changes unless forced, and commits absent from all remote-tracking branches. Apply checks again under lock. A busy or changed checkout can still be skipped.

## What is removed by itself

Scheduled cleanup checks only `runs/` and `temp/` in the data folder. It removes logs of ended turns older than `retention.run_log_days` (14 days by default) and temporary files older than `retention.temp_days` (7 days by default). A file needs a wefton run or turn ID and the matching suffix (`.log` or `.tmp`). A temporary file can also have a `tmp_` ID. Its JSON sidecar must identify the project, the seat and a finished turn. The sidecar stays. Busy seats and files needed for an audit or a gate stay protected.

The runner saves its place separately in each folder. It leaves working copies, branches, refs, dispatch packs, replies and reports alone even when a size limit is exceeded.

## Preview and run manual cleanup

Run `wefton maintenance --project <id> --actor human:me --only worktrees --dry-run` to preview retired copies and build caches. Repeat without `--dry-run` to apply. Change `worktrees` to `review-copies` for stale review copies, `integration-branches` for merged batch branches, `prune` for aged files, dispatch packs, reports, replies and their size limits, or `storage` for database and log maintenance. After an interruption, rerun the same command. It finishes a removal only at its recorded private location and checks any intact copy again.

If a staged version differs from both HEAD and the file on disk, wefton keeps the copy and explains why. Commit the version you want to keep before retrying.

A seat's own copy of your project (`worktrees/`) goes when the seat is retired and it has no open task. The first manual pass records the start of a one-day grace period. Before a copy goes, every commit it holds that your branch does not have, and uncommitted changes as a commit of their own, are saved in your project's repository under `refs/wefton/kept/`. The audit log has one line per copy, with the command that brings the work back. Kept refs stay 90 days, and at most the newest 100.

A copy stays when a process works in it, when it holds a submodule or another repository, or when it holds files git ignores other than build output (`target`, `node_modules`, `.venv`, `__pycache__`, `dist`, `build`): those keep it for 7 days and are never put into history. Your project can name its own build folders with the `retention.copy_build_folders` setting (up to 32 folder names, added to the built-in ones). When ignored files keep a copy, the leader is told their names and sizes once. To keep a copy, `touch <copy>/.wefton-keep`.

Each pass removes up to 8 copies and stops starting new removals after 2 minutes; the next pass goes on with the rest. When a copy's work cannot be saved, the copy stays. `wefton doctor` shows under `copies` what went with its size and the command that brings kept work back, what stays and why, and what could not be removed and why. A folder no seat owns — after a crash the seat is unknown — is kept and told, never removed by itself.

During manual worktree cleanup, build caches (`cargo-targets/`) are held to a tenth of the free disk, at least 10 GB and at most 200 GB (a project setting changes it); the least recently used go first, never one in use.

## Folders

- `.disk-inodes`
- `agent-state`
- `audit-archive`
- `audit-segments`
- `batch`
- `browser`
- `browser-control`
- `budget`
- `cache`
- `cargo-cache`
- `cargo-targets`
- `cargo-targets-evicted`
- `config`
- `control`
- `credentials`
- `dispatch-packs`
- `dispatcher`
- `downloads`
- `evidence`
- `home-left-out`
- `host-service`
- `image-cache`
- `image-identities`
- `index`
- `integration`
- `libraries`
- `locks`
- `login`
- `login-codex`
- `logins`
- `logs`
- `message-failures`
- `models`
- `mods`
- `object-leases`
- `plugin-state`
- `prepared-runtimes`
- `project-masks`
- `projects`
- `red-list-acl`
- `replies`
- `reports`
- `review-copies`
- `review-copies-retained`
- `review-trust`
- `runner`
- `runs`
- `runtimes`
- `sandbox`
- `sandbox-hosts`
- `sandbox-probe`
- `scratch`
- `seat-marks`
- `seat-skills`
- `set-aside`
- `skill-source`
- `spaces`
- `temp`
- `tls-roots`
- `tmp`
- `usage`
- `verify`
- `win-space-acl`
- `window-acl`
- `windows-candidate`
- `worktrees`

## Files

- `.disk-recovery`
- `.disk-reserve`
- `audit-index.db`
- `audit-segments.json`
- `audit.jsonl`
- `audit.log`
- `check-copy-holds.lock`
- `community-admissions.json`
- `community-audit.jsonl`
- `context.json`
- `credentials.lock`
- `home-note.txt`
- `home-openings.json`
- `index-exclusions.txt`
- `kernel-key-names`
- `launch-times.log`
- `launch-times.log.1`
- `library-registry.lock`
- `local-admissions.json`
- `maintenance.lock`
- `mcp-audit.jsonl`
- `models-missing.json`
- `optimizer.json`
- `optimizer.lock`
- `project-memory.lock`
- `red-list.txt`
- `restore-incomplete`
- `runtime-list.json`
- `runtime-list.seq`
- `sandbox.json`
- `secret.key`
- `update-policies.json`
- `usage-pool-sources.lock`
- `usage.json`
- `usage.lock`
- `wefton.db`
- `wefton.db.init.lock`
- `windows-switch-codex.json`

## Names with a changing part (`*`)

- `audit-index.db-*`
- `wefton.db-*`
- `lifecycle-claim-*.lock`
- `lifecycle-events-*.lock`
- `lifecycle-relaunch-*.lock`
- `lifecycle-stop-intent-*.lock`
- `lifecycle-trees-*.lock`
- `audit-*.log`
- `audit-*.log.gz`
- `audit-*.jsonl.gz`
- `.acp-model-*`
- `.audit-migrate-*`
- `.context.json.*-tmp`
- `.red-list.tmp.*`
- `.wefton-*.tmp`
- `.wefton-*.tmp-journal`
- `secret.key.*.tmp`
- `audit-segments.json.tmp.*`
- `wefton.db.pre-upgrade-*.sqlite`

The optional parts of the library (see [library.md](library.md)) are kept in `models` and, under `runtimes`, in `onnxruntime` and `.parts-stage` (unfinished downloads). Disk cleanup leaves them.

A listed file's lock ends in `.lock`, and a half-written replacement of it in `.tmp` or `.new`. A file an interrupted setup left empty or cut is kept with `.cut` at its end.

Outside the data folder, `~/.local/state/wefton` lists the repositories an agent could write, so that their settings are never trusted again. Uninstall keeps this list.

## Audit log

On Linux, `audit-index.db` records the last verified event and lets wefton skip parts of the log whose size, identity and change time still match. You can delete the index while wefton is stopped. On Windows, each read and append checks the whole log. Maintenance also checks the whole log every 6 hours by default and reports a failed pass if it finds a broken chain.

## Backups

`wefton backup create --output <path> --key-file <path>` makes a backup, `wefton backup restore <path> --data-dir <path> --key-file <path>` brings one back.

wefton's own vendor sign-in store (`logins/<vendor>/`, mode `0700` directories and `0600` files) is excluded from backups and agent sandboxes so credentials are never copied into backup archives. After restoring to a new data folder, run `wefton login <tool>` to sign in there. Remove wefton's sign-in for a vendor with `wefton login logout <tool>`.

A pre-upgrade SQLite snapshot beside `wefton.db` is not a backup directory for `backup restore`. Restoring it loses records written after the snapshot. End all wefton processes first: stop each project with `wefton runner stop --project <id> --data-dir <path>`, then stop any Linux host service with `host-service stop --project <id> --data-dir <path>`. If either stop fails, do not proceed until every process using the data folder has ended; prevent automatic restarts. In a POSIX shell, create a new folder beside the store, move `wefton.db` and any `wefton.db-wal` and `wefton.db-shm` into it without deleting them, then copy the snapshot to `wefton.db`. If interrupted, leave wefton stopped and finish the remaining steps; never move the restored store into the preservation folder. Restart with `wefton runner start --project <id> --data-dir <path>` and check `wefton status --data-dir <path>`. The refusal prints paths and commands for the particular store.

On Windows use PowerShell: create the new preservation folder with `New-Item -ItemType Directory`, move the three files that exist with `Move-Item -LiteralPath`, and copy the snapshot with `Copy-Item -LiteralPath`. The refusal prints the actual paths. Windows has no host service in this release; the same stop, failure, restart and check precautions apply.

Backups are signed with a key that you keep outside the backup. `--key-file` takes any file of at least 32 random bytes. On Linux, for example, `head -c 32 /dev/urandom > backup.key`; in Windows PowerShell, for example, `$rng = New-Object Security.Cryptography.RNGCryptoServiceProvider; $key = New-Object byte[] 32; $rng.GetBytes($key); [IO.File]::WriteAllBytes('backup.key', $key)`. The backup records only a fingerprint of the key, so `backup verify` and `backup restore` need the same key file. Backups made by older versions carry their own key, so their integrity cannot be proven: create a new backup, or have the person explicitly accept the risk with `--accept-unverified --actor human:<name>`. The restored audit log records this decision. `backup verify` proves that a backup was made with your key and is unchanged; it does not prove that it is your newest backup. If a backup or restore fails, cleanup removes only entries this command created in this run: nothing the command did not create is deleted, and the target folder is left and named in the error.

## Update

On Linux, `wefton update --check` prints the installed and latest release versions. Run `wefton update` to verify the release files and use `install.sh` to replace the program at its current prefix. If no release has been published yet, both commands say so and leave the program in place; the release notice and `doctor` say the same. The update keeps projects, data, and sign-ins. Restart a running runner after an update (`wefton runner stop`, then `wefton runner start`): until then it cannot start new turns. Only a person on the host can install an update, with `wefton update --actor human:<name>`; a leader with a live lease is refused with that command. For a package or a source build, update it through the original installation method.

On Linux, the runner checks the same release address at most once a day and tells the leader when a newer release appears; it does not install it. Set `runtimes.wefton_release_check` to `false` in project settings to turn the check off. When Codex is on hold or its weekly usage is above 90%, the usage output or hold notice names a community reset-announcement site; wefton does not contact that site.

## Uninstall

On the Linux host, stop each project’s runner and let active seats finish. Run `wefton uninstall` with the copy you want to remove. Check the preview and confirm with the command it prints. Uninstall refuses while a runner or seat is working. Agents in a sandbox cannot uninstall.

The program checks only `share/wefton/installed` under its own installation prefix. It removes the executable only if both its path and contents match the record written by `install.sh`. It first removes the login autostart link and service file if they match this executable and the selected data folder exactly. The executable goes last. Uninstall names changed or unrecognized files and keeps them. Other installations and all directories, even empty ones, stay in place.

If interrupted, run `wefton uninstall` with the same copy again and confirm the remaining items. If the executable is already gone, removal is complete.

The install record and data folder stay in place, including project records, sign-in copies, downloads, runtimes and skill copies. The displayed size is a bounded count of what is really on disk, split into downloaded programs and models versus projects' records and sign-ins. Uninstall prints the command that deletes the folder (writable first, so the read-only runtime snapshots go too) but never runs it. An empty run slice of this data folder is stopped; a slice that is still active is named.

## For the next version (staying readable by this one)

- Keep `store_meta` with these keys and numeric minima; raise `format_read_min` only when old reads would misread.
- Keep the `records` table and the columns old SELECTs use; add tables and columns without removing what is there.
- Keep SQLite `user_version` steps readable: this program reads the marks first and opens what meets its read minimum.
- Keep backup manifest `format` numeric and additive; older readers refuse newer formats as newer, never as broken.
- Keep pre-upgrade copies beside the store named `wefton.db.pre-upgrade-<from>-to-<to>-<nanos>-<pid>.sqlite`.
