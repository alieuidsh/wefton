# wefton on Windows

[繁體中文](windows.zh-TW.md)

Use wefton inside WSL2, Windows' own Linux. A native Windows version comes later.

## Install in WSL2

Keep the project on the Linux filesystem. wefton refuses projects under `/mnt/c` that contain protected files.

1. On Windows 11, in PowerShell, run `wsl --install -d Ubuntu-24.04`. Windows may need to restart.
2. In PowerShell, run `wsl.exe -l -v` and check that Ubuntu's VERSION is 2.
3. Open Ubuntu. Type all the following commands inside Ubuntu: run `sudo apt update && sudo apt install bubblewrap`, then follow the Linux steps in the [README](../README.md).

If something else is missing, for example systemd or memory, `wefton setup` and `wefton doctor` name it and print the command. WSL1 is refused.

## Good to know

- Keep your project in a Linux folder such as `~/projects`, not `/mnt/c` or `/mnt/d`: file work on Windows drives can be many times slower, and case and permissions behave differently. In Windows File Explorer, open `\\wsl.localhost\Ubuntu-24.04\home\<your-ubuntu-user>\projects` (use your Ubuntu user name).
- The data folder must be on the Linux side (`~/.local/share/wefton`). One on a Windows drive is refused, because SQLite files cannot live there.
- Your coding agent may run on Windows and lead from there: `wefton setup --machine` prints a `wslLeader` block with the command and the MCP settings to paste. This starts the typed leader tools by default. Give its tools Linux paths (`/mnt/c/...`). `C:\...` is translated while that drive is mounted, otherwise refused with the Linux path.
- The sandbox protects as on plain Linux. An agent cannot start a Windows program and does not see the Windows drives, except for the project's own work folder. [What it can read and reach](sandbox.md).
- Sign in for wefton with `wefton login <tool>` inside Ubuntu; wefton keeps its own sign-in under `<data_dir>/logins/<vendor>/` (`0700`/`0600`), separate from your terminal's sign-in. Sign out with `wefton login logout <tool>`. On WSL, `wefton login codex`, `wefton login grok` and `wefton login copilot` use their code sign-in; follow the vendor program's instructions if a browser does not open. Other programs run their own sign-in.
- Closing the window does not necessarily stop WSL, but if WSL stops, its runner and running agents stop; Windows sleep pauses their work. When Ubuntu starts again and you log in, setup's systemd user service runs `wefton runner resume` for projects set to run, if `runner.start_at_login` is enabled (the default). It does not promise to continue an interrupted turn exactly where it stopped. `wefton doctor` reports whether work can resume before login. wefton does not keep WSL awake or shut it down.
- Sandbox launches default to 6 GB of memory; `wefton doctor` warns if WSL has little memory. Disk use depends on your work.

## Native Windows: not released yet

There is no download and no installer for a native Windows version. The rest of this page describes what the source code does today on Windows, for people who build it.

- Windows x86_64 on Windows 11; Windows 10 is not supported. Full isolation features need a Windows 11 build at or above the MXC ProcessContainer floor (24H2 26100.9278 / 25H2 26200.9278 / 26H2 26300.9550 / 26H1 28000.2804); older Windows 11 builds use the in-space relay. wefton runs in the signed-in user session, not as a service.

On Windows a restricted token is the base of the sandbox and MXC ProcessContainer is optional (AppContainer was rejected and is not a fallback). Grok Build and GitHub Copilot CLI run on the host and only their tools run in the space. `pi` and agy are not available there.

### First run

```
wefton setup
```

It creates the data directory (default `%LOCALAPPDATA%\wefton\data`, or `--data-dir <path>`), and any missing folder above it, readable only by you, SYSTEM and Administrators, initializes it, and prints in English and Traditional Chinese whether the selected runtimes are ready. It leaves your personal installations alone. Add `--json` for one machine-readable line. Pick a data directory under your user profile: wefton refuses a folder that another account can delete, rename or re-permission, and names that folder, the account and its rights. Entries for app package or app capability SIDs of the forms Windows defines (`S-1-15-2-...`, `S-1-15-3-...`) grant nothing on their own and do not count. Choose Codex with `wefton setup --runtime openai.codex`. For each vendor selected, wefton downloads the newest approved version (about 190 to 410 MB) and verifies the release before running it.

Run `wefton setup` before admitting a runtime: admission refuses a data directory that `wefton setup` has not created yet and names the command. Sign in to Codex with `wefton login codex`; `--login-volume`, `--login-file` and `--login-not-before` are Linux setup flags, and Windows setup refuses them and names that command.

```
wefton sandbox setup
```

Run it once per data directory before the first agent launch. Each agent then runs under its own restricted, low-integrity token in a job with its own desktop; it can write only its worktree and its own space under the data directory, and objects on the red list are hidden from it while it runs. This token has no network boundary, so on Windows a project's network policy must be `full`; `none` and allowlist policies are refused when the project is opened and again before launch. `wefton doctor` checks the access entries and the red-list ledger, and `wefton sandbox revoke --all` removes every access entry wefton wrote.


### What an agent can read and reach

Windows accepts only the network `full` and refuses `none` and an allowlist.

Files on Windows: an agent writes only its worktree and its own space, and the red list is hidden from it, but its restricted token reads whatever the Users group may read. The dispatcher works in its pack folder, yet the token does not narrow what it can read; that needs an app container, planned for a later release.
