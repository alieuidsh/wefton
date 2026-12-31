# Maintain an installation

Only the person can install an update. They set `--actor` to their own identity, for example `human:you`. Forced maintenance preserves uncommitted changes in a retired dirty tree under `refs/wefton/kept/` in the project repository before cleanup. The report and audit name the ref.

Anyone may check for updates. Ask the person to install on the host with their own actor. Before forced cleanup, preserve uncommitted work. If the report lists a ref under refs/wefton/kept/, use its printed branch command to recover the work. Finish open work before switching. The task-set file must exist.
- `wefton update --check` — Check for an update when online. Skip on offline hosts.
- `wefton maintenance --dry-run --project demo --actor human:you` — Preview maintenance. Avoid forcing a live change.
- `wefton project set-main-branch main --project demo --actor human:you` — Correct the recorded branch. Check the repository before switching.
- `wefton index experiment --task-set tasks.json --out-json out.json --out-table out.md` — Compare retrieval on a fixed sample. Skip for routine searches.
- `wefton uninstall` — Preview removal. Never remove a working installation to fix a task.

More topics for `wefton guide` — [Save and restore](backup.md), [Read a large file or check an index](index.md).
