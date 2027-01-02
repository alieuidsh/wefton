# Install wefton for a person's repository

You are the person's own coding agent (Claude Code, Codex or another). You install wefton and then lead the first task with it. The person signs in to their own accounts and answers your questions. Never ask for a password, a token or an API key in the conversation. Give every command a time limit.

We support Ubuntu 22.04, 24.04 and 26.04 (x86_64). We tested clean installs on all three. Other Linux distributions are untested. On Windows, work inside WSL2 ([docs/windows.md](docs/windows.md)).

## 1. Install the program

`curl -fsSL https://github.com/alieuidsh/wefton/releases/latest/download/install.sh | sh`

- To pin the archive, replace `| sh` with `| sh -s -- --version v0.1.1`. This checks the archive checksum and trusts the installer delivered by GitHub.
- If any Ubuntu dependency is missing (see `ubuntuInstall` in setup or doctor output), ask the person to run `sudo apt update && sudo apt install git curl bubblewrap xvfb xauth dbus-daemon x11-apps at-spi2-core`. The private desktop works automatically once its packages are present. Setup can continue without them.
- On Ubuntu 22.04 the default Git 2.34 is too old. Before installing packages, ask the person to run `sudo add-apt-repository ppa:git-core/ppa && sudo apt update`.
- To check the installer too, use the following alternative.

```sh
mkdir -p ~/wefton-install && cd ~/wefton-install &&
U=https://github.com/alieuidsh/wefton/releases/latest/download &&
curl -fsSLO "$U/SHA256SUMS" && curl -fsSLO "$U/install.sh" &&
A=$(grep -o 'wefton-[^ ]*-x86_64-unknown-linux-gnu.tar.gz' SHA256SUMS) &&
curl -fsSLO "$U/$A" &&
A_SUM=$(awk -v file="$A" '$2==file || $2=="*"file {print; n++} END {if (n!=1) exit 1}' SHA256SUMS) &&
I_SUM=$(awk -v file=install.sh '$2==file || $2=="*"file {print; n++} END {if (n!=1) exit 1}' SHA256SUMS) &&
[ "$(printf '%s\n' "$A_SUM" "$I_SUM" | wc -l)" -eq 2 ] &&
printf '%s\n' "$A_SUM" "$I_SUM" | sha256sum --check --strict - &&
sh install.sh --archive "$A" --sums SHA256SUMS
```

Stop on any verification failure. For [build verification](docs/release-verification.md), check all three attestations before installing. Return to the checkout and use `export PATH="$HOME/.local/bin:$PATH"` if needed. Wait for the network decision before setup.

## 2. Set it up in the repository

Before opening a project, tell the person that the default network reaches the internet, local services and devices on the LAN. Recommend keeping it for subscription programs. If they need isolation, follow the [offline setup](docs/sandbox.md#choose-a-narrower-network) first. For an open project it can still be changed for the next turns; that page gives the command. Use the Linux filesystem in WSL2. Projects under `/mnt/c` with protected files are refused.

Interactive setup asks which programs to use and whether to download search models. Only the person can choose pi and authorize metered API use. Search by meaning is optional. The next index can fetch about 360 MB from GitHub and Hugging Face, up to about 900 MB with pictures and sound. The person can keep word search. Ask for both choices together. In their Git checkout run

```sh
wefton setup --json
```

It checks the computer (up to 60 seconds), checks the selected programs and opens the repository as a project. Read the JSON answer:

- `ok` is true: go to step 3.
- `platform_faults` and `human_steps` name what is wrong and the command that repairs it. Commands with `sudo` are for the person to type. Ubuntu 24.04 may need one so that `bwrap` can start.
- A coding program is missing: ask which subscriptions the person has. One is enough. `wefton setup fetch --runtime openai.codex` downloads a reviewed version of that program (about 190 to 410 MB per vendor, kept in wefton's own data folder, which grows by that much) and checks it. Codex and Copilot come from npm, Muse from Meta, Antigravity from Google Cloud Storage, Grok from xAI and pi from GitHub Releases. The other ids are `meta.muse`, `google.agy`, `xai.grok`, `github.copilot` and, for API keys, `pi.pi` ([docs/api-routes.md](docs/api-routes.md)).
- A sign-in is missing: ask the person to run `wefton login codex` in their own terminal (or `wefton login muse`, `wefton login agy`, `wefton login grok`, `wefton login copilot`). Have them open the printed link in their own browser. Each vendor has a separate wefton sign-in. The person's own CLI and its home folder stay untouched.

After each repair run `wefton setup --json` again; it goes on where it stopped. `wefton status --json` answers `"ready":true` when all is done; until then its `next` names what is missing. `"notTried"` means no turn has finished yet, so the sandbox and the sign-in are unproven: follow `next` and bring the first real task to the end (step 3) before trusting `ready`. After three tries without progress, show the person the message and stop.

## 3. Bring the first real task to the end

1. Run `wefton guide` and follow it. You act for the person.
2. Ask the person for one small, real change in this repository, and how much should be reviewed. Explain the three choices of `review.mode` in [docs/review.md](docs/review.md); `standard` holds until they choose.
3. Use the returned `agentId` for the lead actor. Save one brief, then open a worker with `--seat` for that task. Open a reviewer seat right away with an eligible vendor that wrote no part of this job and has allowance left. With one vendor ask for permission before setting `review.diversity` to `prefer`. Send the task once. To wait, use `wefton wait --project <id> --actor <actor> --timeout 540` and give that command the longest limit of your shell tool (10 minutes). It returns earlier when something needs you.
4. Show the person the result before you merge it.
5. Report the task id, the verdict of the reviewer and the commit.

Later, if the person wants it: `wefton setup --operation skills` lists the folders where wefton can put its guide as a skill for your next sessions. Models, effort and all settings: [docs/settings.md](docs/settings.md).

The data is in `~/.local/share/wefton`. If the person wants another folder, set `WEFTON_DATA_DIR` or pass `--data-dir <path>` where supported.
