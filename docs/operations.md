# Replace the Linux program by hand

[正體中文](operations.zh-TW.md)

1. Stop the runner for the project you are working on with `wefton runner stop --project <id>`, then [make a backup](data-folder.md#backups).
2. Use the [installation steps](../README.md#install) for the new release. If you originally passed `--prefix <path>` to `install.sh`, use the same prefix for the replacement.
3. Run `wefton version` to check which copy your shell starts, then `wefton doctor`.

An active session that reports `wefton_upgraded_restart_required` needs to be restarted.
