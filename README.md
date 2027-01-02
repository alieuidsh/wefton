<h1 align="center">wefton</h1>

<p align="center"><img src="docs/assets/cover-en.png" width="860" alt="You don't need another AI. You need a ferret. A ferret runs a blue thread from one worker to the other."></p>

<p align="center"><a href="#install">Install</a> · <a href="#your-first-task">First task</a> · <a href="README.zh-TW.md">繁體中文</a></p>

**wefton is a command-line tool your coding agent runs.** The agent you already talk to (such as Codex or Claude Code) becomes the lead: it writes the task, has other agents in your Git project write the code and review it, and merges locally when checks and review allow it.

You install, set up, sign in and check status once. Then you talk only to the lead, and the lead types `wefton`.

## Why use wefton?

An agent says "done", and you still have to check. Here, "done" is only a report.

<table align="center">
<tr><th width="430">When</th><th width="430">wefton</th></tr>
<tr align="center"><td>A worker reports success; a <a href="docs/checks.md">required check</a> fails</td><td>Refuses the merge. It ran the check itself,<br>in a separate copy with no network.</td></tr>
<tr align="center"><td>The work changed after its review</td><td>Refuses the merge and prints what to do.<br>Changed work needs a new review.</td></tr>
<tr align="center"><td>A review fails</td><td>Returns the findings to the author.<br>Failed checks and reviews share 3 rounds by default; then the lead decides.</td></tr>
</table>

**Three changes passed review. The combined check failed.**

A small demonstration project, about eleven minutes:

<table align="center">
<tr><th width="430">Agent</th><th width="430">Change</th></tr>
<tr align="center"><td>Codex</td><td>Added coupons</td></tr>
<tr align="center"><td>Muse</td><td>Wrote a receipt that used <code>total</code></td></tr>
<tr align="center"><td>Codex</td><td>Renamed <code>total</code> to <code>subtotal</code></td></tr>
</table>

No text conflict. The lead asked for a combined check; wefton ran it, and it failed before `main` moved. Two merged. The lead sent the receipt back to Muse; it merged after a second review. Six tests pass on `main`.

## Install

Runs on Ubuntu 22.04, 24.04 or 26.04 (x86_64); on Windows 11 inside WSL2.

- On **Ubuntu 22.04**, [update Git](docs/first-task.md#before-you-install) first.
- On **Windows 11**, install and sign in inside Ubuntu on [WSL2](docs/windows.md), and keep the project in the Linux file system.

Install the system packages. bubblewrap is for the sandbox; the five after it are for the [separate desktop](docs/desktop.md):

```sh
sudo apt update && sudo apt install -y git curl bubblewrap xvfb xauth dbus-daemon x11-apps at-spi2-core
```

```sh
(cd "$(mktemp -d)" &&
  U=https://github.com/alieuidsh/wefton/releases/latest/download &&
  curl -fsSLO "$U/install.sh" && curl -fsSLO "$U/SHA256SUMS" &&
  sha256sum --check --ignore-missing SHA256SUMS &&
  sh install.sh)
```

wefton installs in `~/.local/bin`. The installer prints `wefton setup` last. If the line above it starts with `export PATH=`, run that whole line first. Then go to a Git project with at least one commit and run:

<!-- WALK: setup -->

```sh
wefton setup
```

Choose which [coding CLIs](#supported-coding-clis) to install. You can pick just Codex.

Follow the [table below](#supported-coding-clis) to sign in to each CLI you chose, or to configure pi. For Codex, run `wefton login codex` and open the link in your browser. Run `wefton setup` again so that it can check the account and finish. Then run `wefton status`. When it says `Next: wefton guide`, you are ready: the lead runs that command.

## Your first task

In your project folder, open the coding agent you already use (one that can run commands, such as Codex) and let it lead. Paste this into chat.

> Run `wefton guide` and follow it. Have one AI add the project’s test command to the README and another review it by running it exactly as written. Change only the README. Ask before starting other AI agents. Show me the diff, test results and review. Wait for my approval before merging.

1. The lead defines the change and acceptance criteria, then picks a writer and reviewer.
2. wefton runs any [required checks](docs/checks.md) offline in a separate copy. The reviewer tries the documented command.
3. You [check the results](docs/first-task.md#what-to-check-before-merging). Once you agree, the lead merges locally.

Next, a real bug: [Fix a signup form that rejects leap day birthdays](docs/first-task.md#ask-for-a-bug-fix)

## How does wefton compare?

Many tools give you a window to run several AIs in. wefton gives your own AI the commands.

Each worker runs in a sandbox, and wefton prefers a reviewer from another vendor when one is signed in.

[Full comparison and sources](docs/comparison.md)

## Supported coding CLIs

wefton is free and open source. Each coding CLI runs on your own subscription; with pi you pay your API provider for what you use. A team uses more tokens: [3.5 times one AI on four small tasks](docs/first-task.md#what-does-it-cost).

<table align="center">
<tr><th width="430">Coding CLI and runtime ID</th><th width="430">Sign-in command or API setup</th></tr>
<tr align="center"><td><strong>Codex</strong> · <code>openai.codex</code></td><td><code>wefton login codex</code></td></tr>
<tr align="center"><td><strong>Muse</strong> · <code>meta.muse</code></td><td><code>wefton login muse</code></td></tr>
<tr align="center"><td><strong>Antigravity</strong> · <code>google.agy</code></td><td><code>wefton login agy</code></td></tr>
<tr align="center"><td><strong>Grok Build 2.x</strong> · <code>xai.grok</code></td><td><code>wefton login grok</code></td></tr>
<tr align="center"><td><strong>GitHub Copilot CLI</strong> · <code>github.copilot</code></td><td><code>wefton login copilot</code></td></tr>
<tr align="center"><td><strong>pi</strong> · <code>pi.pi</code></td><td><a href="docs/api-routes.md">Set up an API route</a></td></tr>
</table>

**You can use just Codex.** One session leads and another writes the code. Once you allow reviews by the same provider ([`review.diversity`](docs/review.md#who-reviews)), a third Codex session can review the change. Claude Code can lead but can’t take assignments yet; pair it with any CLI above.

## Safety and boundaries

Each worker runs in a bubblewrap sandbox, on its own copy of the project and its own branch. It sees the project, plus files you share read-only with `wefton home open`. SSH keys, cloud sign-ins, other vendors' sign-ins and `.env` files are hidden from it. Your checkout and `main` do not change until the merge. wefton never pushes or deploys.

The sandbox has network access, which [you can narrow](docs/sandbox.md#choose-a-narrower-network). What agents read, even files shared read-only, can go to the model provider: [details](docs/sandbox.md#what-can-leave-your-machine).

## Documentation

<table align="center">
<tr><th width="430">Use wefton</th><th width="430">Maintenance and development</th></tr>
<tr><td>

- [From installation to your first merge](docs/first-task.md)
- [Install with your AI](INSTALL_FOR_AGENTS.md) · [Features](docs/features.md)
- [Roles](docs/roles.md) · [Settings](docs/settings.md) · [Shared skills](docs/skills.md)
- [Batch commands](docs/batch.md) · [Browser](docs/browser.md) · [Experiments](docs/experimental.md)
- [What it costs](docs/first-task.md#what-does-it-cost) · [Usage](docs/usage.md)

</td><td>

- [Troubleshooting](docs/troubleshooting.md) · [Backups](docs/data-folder.md#backups) · [Uninstall](docs/data-folder.md#uninstall)
- [Build](CONTRIBUTING.md#build-and-check) · [Package](docs/release-checklist.md#package) · [Verify a release](docs/release-verification.md)
- [Report a security issue](SECURITY.md) · [Release notes](CHANGELOG.md)
- [Apache-2.0 license](LICENSE) · [NOTICE](NOTICE)

</td></tr>
</table>
