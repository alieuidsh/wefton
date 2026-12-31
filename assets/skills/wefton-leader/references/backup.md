# Save and restore

Only the person can restore with `--accept-unverified`. Supply their identity with `--actor`, for example `human:you`. The restored audit log records this exception.

If verification fails, stop and ask the person. Only they can decide whether to accept an unverified backup. Keep the recovery audit.
For the person on Linux. Use your own paths and protect the key separately. Keep the original data until you have validated the restored copy. Paths must be absolute, and the key file must hold at least 32 random bytes, e.g. `head -c 32 /dev/urandom > backup.key`.
- `wefton backup create --output /home/you/snapshot --key-file /home/you/backup.key` — Take a snapshot before changes. Avoid reusing a destination.
- `wefton backup verify /home/you/snapshot --key-file /home/you/backup.key` — Check integrity before restoring. Stop on failure.
- `wefton backup restore /home/you/snapshot --data-dir /home/you/recovered --key-file /home/you/backup.key` — Restore into a fresh directory. Never overwrite live data.

More topics for `wefton guide` — [Maintain an installation](upkeep.md).
