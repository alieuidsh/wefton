# What an agent can read and reach

[繁體中文](sandbox.zh-TW.md)

This page is about Linux, also inside WSL2. wefton runs each managed agent in a bubblewrap sandbox. The vendor program's own questions and its own sandbox are switched off inside it, because wefton's sandbox is the border.

## Files

- Workers and reviewers normally work in separate copies. An agent working directly in your checkout can change `.git`. Read the changes before running code with your own permissions. See the [Git and filesystem limits](security-model.md) before reusing a workspace.
- Workers, reviewers and researchers see, read-only: the system folders (of `/etc` only what programs need), the project, the tools it uses, and what you opened with `wefton home open <path>`. The project and what you opened stand under `/host`.
- Common secrets are hidden: SSH keys, cloud sign-ins, the sign-ins of other vendors' programs, `.env` files in the protected places. The protected list covers the project, the data folder, opened folders and named places.
- Nothing else of this computer is in the sandbox: no other project, no other home folder, no other disk. An agent that misses a file tells its leader the path, and `wefton home open` adds it. [More about opening](home-tools.md#opening-a-path).
- wefton looks through the project and the opened folders when a turn starts, and hides secrets, sockets and pipes in them. What a program of yours creates there while the agent runs is visible to it until its next turn.
- The dispatcher, the agent that only gives out work, sees nothing but its own pack folder, read-only.
- Each sandbox has its own `/dev/shm` (a private tmpfs, never the host's), so programs using shared memory such as Python multiprocessing work; it is gone when the turn ends.

## What can leave your machine

Your model provider receives the prompts the AI sends, which may include code and the contents of files you shared read-only with `wefton home open`. The AI program’s own sign-in data can also leave the machine over an open network.

See [how wefton starts Muse with contributor mode off](usage.md#muse-contributor-mode) and [which accounts to use in the built-in browser](browser.md#what-the-browser-does-not-promise).

## The agent's own sign-in

An agent needs the sign-in of the program it runs on, so that file is readable inside its sandbox. Everything the agent starts can read it too. With an open network it can also be sent away, for example when a web page or an installed package tricks the agent. If you think that has happened, sign out with `wefton login logout <tool>` (and revoke sessions on the vendor side) and sign in again with `wefton login <tool>`.

wefton owns its own sign-in store per data folder under `<data_dir>/logins/<vendor>/` (`0700` directories, `0600` files). It never reads, copies, moves, or links your terminal's sign-in files (`~/.codex`, `~/.config/muse`, `~/.grok`, `~/.copilot`, `~/.gemini`), and both `<data_dir>/logins/` and your terminal sign-in folders stay hidden from agent sandboxes, backups, and indexes. Sign out of wefton's copy with `wefton login logout <tool>`.

Each vendor store has one lock (`<data_dir>/locks/login-<vendor>.lock`) and one state machine (`SignedIn`, `Renewing`, `SignInNeeded`):

- **Codex (`openai.codex`)**: runs with `-c cli_auth_credentials_store=file` so credentials stay in `<data_dir>/logins/openai.codex/auth.json` rather than the OS keyring. Each seat receives a private stripped copy (refresh token removed). Renewal runs outside the sandbox before the turn starts (at most once per refused sign-in) and during long turns; fresh tokens are pushed into running seats from outside.
- **Muse (`meta.muse`), Grok (`xai.grok`), Copilot (`github.copilot`)**: every seat receives its own private copy of the sign-in file, so any number of seats turn side by side with no wait. A running seat's file is never changed. Every few seconds (also at the end of the turn, and after a crash on the next start) wefton takes a seat's file back into the store only when, under a short lock, the store still holds exactly what the seat was given, the seat's bytes differ, and they are the vendor's full shape — anything else is thrown away silently. When two renewals race, the first one wins; no time is compared. It cannot confirm that the account stayed the same. A turn whose copy went stale because another seat renewed is tried again with the store's present copy; only a genuinely dead sign-in waits for you (`sign_in_required`).
- **Antigravity (`google.agy`)**: runs with `GEMINI_HOME` pointing to `<data_dir>/logins/google.agy/` and `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` so tokens stay in a file rather than the OS keyring. Its sign-in through `wefton login agy` runs with a home folder of its own below that folder, so your own `~/.gemini` is never touched.

When a vendor refuses its sign-in, affected work moves to a held state (`sign_in_required`) and one notice names `wefton login <tool>`. After you sign in again, held work resumes automatically.

## An agent outside the sandbox

An agent that runs on the host with your own shell and no wefton seat has your rights: it passes every person-only check (restore, update, setup, keys, admission, project move, uninstall, sign-in, person-only settings), because wefton cannot tell it apart from you. So the leading agent works from a seat, and every other agent works in the sandbox.

## Network

The default is `full`: the agent shares the network of this computer. It reaches the internet, services that listen on `127.0.0.1` (a database, a notebook server, a local model server), and other devices in your network, such as the router or a NAS. wefton does not filter these connections. Subscription plans need network access.

On kernels before Linux 6.12 it also reaches abstract Unix sockets of your desktop session, for example the X server. From 6.12 on wefton closes this. `wefton doctor` says so when it applies.

## Choose a narrower network

The other choice is `none`: no network at all. You choose it before the repository is opened as a project; for an open project, you or the lead changes it for the next turns with `wefton project limits set sandbox.network=none --project <id> --actor <actor>` (back with `=full`). Running turns keep the network they launched with. A worker cannot change it. `wefton status` and `wefton doctor` show every project's network under `projectNetworks`.

1. `wefton setup --no-project`
2. In `~/.local/share/wefton/sandbox.json` change `"network": "full"` to `"network": "none"`. It then holds for every project that you open from now on.
3. In the repository: `wefton project open --actor human:<you>`

`wefton settings show --project <id>` shows the network of a project in the line `project.sandbox`.

What then stops working: Codex, Muse, agy, Grok and Copilot, because their models are on the internet; package downloads; the browser; tool servers that need the network. What works: `pi` with [an API key](api-routes.md). It has no network in either case and reaches only its model, through wefton.

A list of allowed addresses does not exist yet. A project that asks for one is refused.

## Hide more paths

List them in `red-list.txt` in the data folder (`~/.local/share/wefton/red-list.txt`), one entry per line:

```
# a folder and everything in it
/home/you/private
~/notes/clients
# any file or folder with this name, anywhere
customer-data.csv
```

- An entry is an absolute path, a path under `~/`, a path that starts with an environment variable such as `$HOME/`, or a bare name that matches anywhere. `*`, `?` and `**` work, and `{a,b}` matches either alternative. `[`, `]`, `\`, `.` and `..` are refused. Lines that start with `#` are comments.
- A line that starts with `!` exempts paths from the broad built-in rules (`*.pem`, `*.key`, `*.asc`, `.env.*`), never from the core list.
- The file holds at most 256 lines and 64 KiB. The same list keeps those files out of the code index.
- Afterwards run `wefton doctor`. It says how many protected paths it checked, and names an invalid line by its number.

## Wefton's own git commands

On Linux, Wefton's own git commands that touch a repository run inside a bubblewrap sandbox and are refused when bubblewrap cannot start, so a repository's hooks, filters and helper programs never run directly on this computer.
