# Check a Windows space

For the person on Windows. Replace sample IDs with the recorded space values.
- `wefton sandbox setup` — Initialize identities once. Skip for a working setup.
- `wefton sandbox probe --mode process-container` — Test optional isolation. Avoid assuming support.
- `wefton sandbox prove` — Check isolation after a change. Avoid running per command.
- `wefton sandbox space create --agent agent-7` — Create a new space. Avoid duplicate spaces.
- `wefton sandbox explain --agent agent-7 --agent-sid S-1-5-21-1 --env-sid S-1-5-21-2 --path C:/wefton/work` — Inspect access. This changes no rights.
- `wefton sandbox clear-grant grant-9f2` — Clear only after the owner exits. Never clear a live grant.
- `wefton sandbox revoke --all` — Remove all grants only when decommissioning. Avoid for one space.

More topics for `wefton guide` — [Limits and private files](limits.md).
