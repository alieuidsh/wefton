# Setup and settings in detail

[繁體中文](settings.zh-TW.md)

You need this page only when the defaults do not fit. All of it is for Linux.

`optimize.mode` (`auto`, `propose`, `off`) — In every mode this release only analyzes reviews and offers advice. It saves your mode for a future release.

On Linux, the `--candidate-probe` option of `setup` can check a candidate against the bundled signed runtime list while it is valid. A probe does not admit the program.

## Environment

Every switch below is read from the process environment. Test-only
switches (`WEFTON_TEST_*`, the canary plant, the test measurements, the
hand-over kill/stop hooks, the native-library overrides) do nothing in a
release build; the installed binary does not even name them.

| Variable | Meaning |
|---|---|
| `WEFTON_DATA_DIR` | The data folder (see below for the full order). |
| `WEFTON_LANG` | `en` or `zh-TW` (`zh_TW` counts too); otherwise the system locale decides. |
| `WEFTON_PROJECT`, `WEFTON_PROJECT_ID` | The default project; `WEFTON_PROJECT` wins. |
| `WEFTON_ACTOR` | The terminal default accepts only `human:<name>`. To act as the lead, unset this variable and pass `--actor agent:<agent-id>` on commands that accept it. |
| `WEFTON_SKILLS_DIR` | Where skills load from; otherwise per runtime. |
| `WEFTON_API_KEY` | The gateway key. |
| `WEFTON_RUNNER_AUTO_START=0` | The runner stays off; queuing commands say so. |
| `WEFTON_CANARY_CONNECT` | `host:port` the setup/doctor canary reaches instead of the vendor API (offline hosts, tests). |
| `WEFTON_MCP_MAX_CALLS` | Tool calls per `wefton mcp` session. |
| `WEFTON_RUNTIME_LIST_URL` | The signed runtime list comes from here instead ([how](runtime-list-signing.md)). |
| `WEFTON_HOME_TOOLS_MAX_ROW_MB`, `WEFTON_HOME_TOOLS_MAX_STORE_MB` | Caps for home tools ([how](home-tools.md)). |
| `WEFTON_WATCHDOG_ALERT_HOOK` | A command the watchdog runs with its alert on stdin. |
| `WEFTON_WORKTREE` | The worktree agent tools use (or `--worktree`). |

## Setup

Choose a vendor with `wefton setup --runtime <id>`, for example `openai.codex`. For each vendor you choose, wefton downloads the newest approved version (about 190 to 410 MB) into `runtimes/fetched/<id>/` in its data folder. Running setup again reuses a verified copy of the same version. Wefton leaves your own programs alone and never searches PATH, your home directory or common installation folders for vendor programs. Sign in separately for wefton, for example with `wefton login codex`. Open the link in your own browser. The sign-in is per vendor and leaves your usual CLI’s home alone.

If you are offline or use a company mirror, specify the file with `wefton setup --runtime <id> --runtime-binary <path>`. Maintenance reports the version of a file you specify and leaves it unchanged. Only copies downloaded by wefton receive automatic updates.

Setup asks exactly two questions. First, which vendor programs you use: only the ones you choose are downloaded. `pi` stands in the same list as "your own API key, paid by use", and choosing it is itself the yes to API keys; only a person can say it, and there is no separate API question. Second, whether to download the model for searching by meaning (about 360 MB, up to about 900 MB with pictures and sound). Nothing of it is fetched before your yes, not in the background and not at the first use of a library. Without consent, search matches words. `wefton settings set search.meaning on --actor human:<name>` enables the download on the next index.

- `wefton setup --json` answers with `steps[]` (`step`, `ok`, `detail`), `platform_faults` and `human_steps`. It can be run again at any time and goes on where it stopped. `--no-project` leaves out the project.
- `wefton doctor --no-canary` looks at the computer and changes nothing. Without `--no-canary` it also starts a test sandbox (up to 60 seconds).
- `wefton setup fetch --runtime <id>` downloads a vendor's program from wefton's reviewed list, checks the download before unpacking it and puts it in the data folder. Several ids are separated by commas. It waits at most 15 minutes for each program. It exits with 0 when all are ready, 1 when one failed, 2 when the command was wrong.
- `wefton setup fetch --check` reports how installed programs compare with the reviewed list and downloads nothing. Use `wefton setup fetch --runtime <id>` to download and admit a program.
- To name a program file yourself: `wefton setup --runtime <id> --runtime-binary <path> --actor <actor>`. wefton checks the vendor's release before the program runs and refuses what it cannot check.
- Errors look like `{"ok":false,"code":"...","reason":"...","message":"...","messageZh":"..."}`.
- Another data folder: set `WEFTON_DATA_DIR` or pass `--data-dir <path>` where supported. For example, `wefton version --json` does not take that flag.

## Read and change settings

- `wefton settings show --project <id>` prints one line for each setting: its value, where it comes from and the allowed values.
- `wefton settings set <key> <value> --project <id> --actor <actor>` changes one project setting. For project limits you can also use `wefton project limits set <key>=<value> --project <id> --actor <actor>`.
- `search.meaning` and the Linux setting `runner.start_at_login` apply to the entire data folder. For example, `wefton settings set search.meaning off --actor human:<name>` disables meaning search.

## Models

- `wefton models list` shows the models and effort levels of your programs. Setup and maintenance keep the list fresh.
- `wefton agent set-model <agent> --model <model> --effort <effort> --project <id> --actor <actor>` changes an agent.
- A rule of thumb: a dispatcher fast and cheap, a worker middle to high, a reviewer one step above the worker, a researcher with web access and a long context.

## The background runner

The runner starts the turns of the agents. The next command that queues work starts it (`agent ask`, `dispatch launch`, `review assign`, `agent resume`) and says so in one line. If the start fails, the work stays queued and the line says how to start it by hand: `wefton runner start --project <id>`.

It stops by itself after 10 minutes without work. A pending reminder keeps it alive (`runner.alert_first_minutes`, 15 by default).

| Setting | Effect |
|---|---|
| `runner.idle_exit_minutes` | 1 to 1440, default 10 |
| `runner.stay_resident=true` | never stops by itself |
| `runner.auto_start=false` | commands do not start it; `WEFTON_RUNNER_AUTO_START=0` does the same from the environment |

`host-service serve` exits after 10 minutes without a connection once the project's turns, settlement, cleanup and queued writes have finished. Use `--idle-ms 0` to keep it running. Under a supervisor use `Restart=on-failure` so that a clean exit stays stopped.

The Linux `host-service stop` subcommand takes a project ID with `--project`. It closes admission to new turns and gives open work up to 30 seconds to finish. If work remains at the deadline, the command names it. Start the service again with `host-service supervise` or `host-service serve --resume-stop-intent` to resume recovery from disk. A suspend notice may give the host a shorter deadline.

## Skills for your own agent

`wefton setup --operation skills` lists the available skills folders. If no suitable folder appears, set `WEFTON_SKILLS_DIR` to the absolute path of your skills folder for both commands.

`wefton setup --operation skills-copy --target <dir> --confirmed` creates four folders side by side in the selected target, `wefton/`, `wefton-leader/`, `wefton-dispatch/` and `wefton-handover/`. Setup keeps existing guides. Choose another listed target for a fresh copy. Your agent sees the guides in its next session. Until then use `wefton guide`.

## API keys

For `pi`, see [API routes](api-routes.md). For another program a person can also put a key into the keyring of the Linux kernel, in their own terminal, with the key in a shell variable that is not exported:

`printf %s "$key" | wefton setup --operation api-paste --runtime <id>`

`wefton setup --operation api-status --runtime <id>` says whether it is there. The keyring is empty after a restart of the computer, and may be emptied when the last session ends; then paste the key again. `storageUnavailable` means that the keyring could not be reached.
