# Stall-zero supervision and grants

> **Note:** On Linux with a systemd user manager, `wefton runner start` (and automatic starts after queued work) now manages a per-project transient user unit directly, and `wefton setup` installs a per-data-folder login resume unit (`wefton runner resume`). The system-level runner unit template is for administrators who opt in to system-wide units.

## Do not combine NoNewPrivileges=yes with SystemCallFilter=

Hardening a unit with `NoNewPrivileges=yes` together with
`SystemCallFilter=` makes wefton read kernel confinement
(no_new_privs with a seccomp filter) and refuse person commands run
under it (`wefton runner`, and the child `wefton session run --actor
human:runner` with it). Either setting alone is fine. `wefton doctor`
reports the confinement when it runs in such a place.

## Runner idle exit under supervision

The runner daemon exits on its own after ten minutes with no running and no
queued work (tunable with `runner.idle_exit_minutes`, default 10). The
`wefton-runner@.service` unit keeps `Restart=on-failure` on purpose: a clean
idle exit (status 0) is expected, so the unit stays inactive instead of
restarting, and the next command that queues runner work (`agent ask`,
`dispatch launch`, `review assign`, `agent resume`) starts the runner again
itself and prints one plain line that it did. Projects that must stay
always-on under supervision set `runner.stay_resident=true` so the daemon
never idle-exits.

Linux runtime grants require `stall-zero-a`, an explicitly declared
`windows-build` prerequisite, an allowlist in the local
`windows-build-controller.json` and a verified network-isolated retained
bubblewrap launch. A controller can run under the same interactive UID at
`/run/user/<uid>/wefton-controller/<socket>` with an owner-controlled directory.
The peer UID and socket identity are still checked. A separately managed
controller under `/run/wefton-controller` remains supported. The controller
pathname and lease are not passed into the guest. Missing admission evidence
fails closed. Native Windows does not enable this route on this branch. Do not
turn it on on the basis of the CLI's default refusal alone. Windows host
admission is intended to use the interactive user and the AppContainer/ACL
boundary when the WINLIFT G23 integration is available.
