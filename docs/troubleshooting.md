# Troubleshooting

[正體中文](troubleshooting.zh-TW.md)

Use the code in the output of `wefton doctor` or `wefton setup` to pick the next step. Both commands print the repair as the next step: the whole command to copy, what it needs (your password, once) and changes, and `wefton setup` after it. Rerunning the same command without doing that step changes nothing.

| Code | What to do |
| --- | --- |
| `shell_git_too_old` | We support Ubuntu 22.04, 24.04 and 26.04 (x86_64). We tested clean installs on all three, using Git 2.56 on 22.04 because its default Git 2.34 is too old. On 22.04, run `sudo add-apt-repository ppa:git-core/ppa && sudo apt update && sudo apt install -y git`, then rerun `wefton setup`. |
| `bwrap_missing` | Install the bubblewrap package (`sudo apt update && sudo apt install bubblewrap`), make sure it is on `PATH`, then rerun `wefton setup`. |
| `sandbox_namespace_denied` | Run the printed command (it needs your password once and only lets bubblewrap create user namespaces), then rerun `wefton setup`. |
| `sandbox_user_scope_unavailable` | The login session has no usable systemd user scope (often: no `cpu` controller, as on Ubuntu 22.04). Run `sudo mkdir -p /etc/systemd/system/user@.service.d && printf '[Service]\nDelegate=cpu cpuset io memory pids\n' | sudo tee /etc/systemd/system/user@.service.d/delegate.conf`, then `sudo systemctl daemon-reload`, log out fully and back in (or reboot), and rerun `wefton setup`. Without the `cpu` controller the sandbox still runs with its memory and process limits and says so once. |
| `sandbox_seccomp_unavailable` | Run where the kernel allows sealed memory files (not inside a container that blocks them), then rerun `wefton setup`. |
| `sandbox_apparmor_profile_missing` | On Ubuntu 24.04+: allow user namespaces for bwrap with a persistent AppArmor profile (run `wefton doctor` for the command), then rerun `wefton setup`. |
| `sandbox_launch_failed` | Fix the mount or permissions named in the detail, then rerun `wefton setup`. |
| `data_dir_mode` | Run `chmod 700 <data-dir>` on the named folder, then rerun `wefton setup`. |
| `data_dir_parent` | Pick a data folder whose parent directories only you can change. |
| `data_dir_unusable` | Pass a writable location with `--data-dir <data-dir>` and rerun `wefton setup`. |

For the setup report and the read-only diagnostic, see [setup and settings](settings.md#setup).
