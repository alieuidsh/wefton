<h1 align="center">wefton</h1>

<p align="center"><img src="docs/assets/cover-en.png" width="860" alt="You don't need another AI. You need a ferret. A ferret runs a blue thread from one worker to the other."></p>

<p align="center">In one Git project, one AI writes code, another reviews it, and wefton merges approved changes locally.</p>

<p align="center"><a href="#install">Install</a> · <a href="#your-first-task">First task</a> · <a href="#how-does-wefton-compare">Compare</a> · <a href="#documentation">Docs</a> · <a href="README.zh-TW.md">繁體中文</a></p>

<p align="center"><strong>17:50 → 17:55</strong> · A shopping cart update by three AI agents</p>

<table>
<tr><th align="center" width="287">Codex</th><th align="center" width="287">Muse</th><th align="center" width="287">Antigravity</th></tr>
<tr><td align="center">Changes discounts</td><td align="center">Sets the free shipping threshold</td><td align="center">Reviews both changes</td></tr>
</table>

<p align="center"><strong>Both changes passed review and merged locally. All 8 tests passed.</strong></p>

## Why use wefton?

- **Work in parallel.** Each AI gets its own project copy and Git branch, keeping unfinished edits separate.
- **Talk to one AI.** Your usual AI leads the team, assigns work and answers the others’ questions.
- **Send rejected work back.** The author revises it for another review. The lead steps in at the retry limit.
- **Test changes together.** Ask the lead to try both edits before merging. Failed required checks block merges by default.
- **Keep working on your desktop.** The AI opens apps on a [separate desktop (beta)](docs/desktop.md) that closes after each turn.

## Install

Use Ubuntu 22.04, 24.04 or 26.04 on x86_64.

- On **Ubuntu 22.04**, [update Git](docs/first-task.md#before-you-install) first.
- On **Windows 11**, use Ubuntu in [WSL2](docs/windows.md) for installation, sign-in and your project files.

Install the system packages for the sandbox and separate desktop:

```sh
sudo apt update && sudo apt install -y git curl bubblewrap xvfb xauth dbus-daemon x11-apps at-spi2-core
```

```sh
curl -fsSL https://github.com/alieuidsh/wefton/releases/latest/download/install.sh | sh
```

wefton installs in `~/.local/bin`. The installer prints `wefton setup` last. If the line above it starts with `export PATH=`, run that whole line first. Then go to a Git project with at least one commit and run the following command.

<!-- WALK: setup -->

```sh
wefton setup
```

Choose which [coding CLIs](#supported-coding-clis) to install. You can pick just Codex. With pi, you pay your API provider for what you use. For subscriptions, [sign in separately](docs/first-task.md#setup-and-sign-in).

For Codex, run `wefton login codex` and open the link in your browser to sign in. Run `wefton setup` again so that it can check the account and finish. Then run `wefton status`. When it says `Next: wefton guide`, you can assign your first task.

## Your first task

In your project folder, open Codex or another AI that can run commands. Paste this into chat.

> Run `wefton guide` and follow it. Have one AI add the project’s test command to the README and another review it by running it exactly as written. Change only the README. Ask before starting other AI agents. Show me the diff, test results and review. Wait for my approval before merging.

1. The lead defines the change and acceptance criteria, then picks a writer and reviewer.
2. wefton runs any [required checks](docs/checks.md) offline in a separate copy. The reviewer tries the documented command.
3. You [check the results](docs/first-task.md#what-to-check-before-merging). Once you agree, the lead merges locally.

In another run, Codex wrote the code and Muse sent it back because it accepted values over 100%. It passed after Codex fixed it. Here’s the terminal excerpt (a script assigned the work in place of the lead AI).

```text
12:40:57 TASK_ASSIGN … GOAL: Add textkit.percent.parse_percent(text)
12:41:37 TASK … REPORTED
12:44:18 REVIEW FAIL … it accepts values over 100
12:44:28 ROUTED rework_request … round 1/3
12:45:08 TASK … REPORTED
12:46:28 REVIEW PASS … all five SPEC rules hold
CHECK unittest: exit 0
DONE: COMPLETE … 3 tests passing
```

<table>
<tr><th align="center" width="430">A good fit if</th><th align="center" width="430">Skip it if</th></tr>
<tr><td>You have changes to make in parallel that need testing together.</td><td>You only need a small fix.</td></tr>
<tr><td>You want a second AI to check the work against your requirements.</td><td>You only have Claude Code. It can lead but can’t take assignments yet.</td></tr>
<tr><td>You run Ubuntu or WSL2 on Windows 11.</td><td>You only use macOS. There’s no build yet.</td></tr>
</table>

On [four small tasks](docs/first-task.md#what-does-it-cost), our team of AI agents used **about 3.5 times as many tokens** as one AI. A team is a good fit when you can split the work or want a second opinion.

## How does wefton compare?

Most tools here give you a window where you can switch between AI agents. Your usual AI takes the lead and runs wefton from the command line.

By default, wefton runs each worker in a sandbox and prefers a reviewer from another provider before merging.

<table>
<tr><th align="center" nowrap width="156">Tool</th><th align="center" nowrap width="82">Stars</th><th align="center" nowrap width="118">Who leads</th><th align="center" nowrap width="100">Desktop</th><th align="center" nowrap width="106">Phone</th><th align="center" nowrap width="105">Sandbox</th><th align="center" nowrap width="193">Cross-vendor review</th></tr>
<tr><td align="center" nowrap><strong>wefton</strong></td><td align="center" nowrap>New</td><td align="center" nowrap>Lead AI</td><td align="center" nowrap>No</td><td align="center" nowrap>No</td><td align="center" nowrap>✓</td><td align="center" nowrap>Preferred</td></tr>
<tr><td align="center" nowrap>Orca</td><td align="center" nowrap>226k</td><td align="center" nowrap>You or AI</td><td align="center" nowrap>✓</td><td align="center" nowrap>✓</td><td align="center" nowrap>—</td><td align="center" nowrap>—</td></tr>
<tr><td align="center" nowrap>Paperclip</td><td align="center" nowrap>126k</td><td align="center" nowrap>You or AI</td><td align="center" nowrap>Web</td><td align="center" nowrap>✓</td><td align="center" nowrap>By setup</td><td align="center" nowrap>—</td></tr>
<tr><td align="center" nowrap>T3 Code</td><td align="center" nowrap>118k</td><td align="center" nowrap>You or AI</td><td align="center" nowrap>✓</td><td align="center" nowrap>✓</td><td align="center" nowrap>No</td><td align="center" nowrap>—</td></tr>
<tr><td align="center" nowrap>Ruflo</td><td align="center" nowrap>86k</td><td align="center" nowrap>AI team</td><td align="center" nowrap>—</td><td align="center" nowrap>—</td><td align="center" nowrap>—</td><td align="center" nowrap>—</td></tr>
<tr><td align="center" nowrap>Multica</td><td align="center" nowrap>62k</td><td align="center" nowrap>You</td><td align="center" nowrap>✓</td><td align="center" nowrap>Build iOS</td><td align="center" nowrap>—</td><td align="center" nowrap>—</td></tr>
<tr><td align="center" nowrap>Herdr</td><td align="center" nowrap>57k</td><td align="center" nowrap>You or AI</td><td align="center" nowrap>✓</td><td align="center" nowrap>✓</td><td align="center" nowrap>—</td><td align="center" nowrap>—</td></tr>
<tr><td align="center" nowrap>AI + subagents</td><td align="center" nowrap>Varies</td><td align="center" nowrap>Parent AI</td><td align="center" nowrap>Varies</td><td align="center" nowrap>Varies</td><td align="center" nowrap>Varies</td><td align="center" nowrap>—</td></tr>
</table>

— means the official docs don’t say. Sorted by GitHub stars on 2026-12-31. [Full comparison and sources](docs/comparison.md)

## Supported coding CLIs

wefton is free and open source. Use your own subscription or API access. Reviews and revisions also [use tokens](docs/usage.md).

<table>
<tr><th width="430">Coding CLI and runtime ID</th><th width="430">Sign-in command or API setup</th></tr>
<tr><td><strong>Codex</strong> · <code>openai.codex</code></td><td><code>wefton login codex</code></td></tr>
<tr><td><strong>Muse</strong> · <code>meta.muse</code></td><td><code>wefton login muse</code></td></tr>
<tr><td><strong>Antigravity</strong> · <code>google.agy</code></td><td><code>wefton login agy</code></td></tr>
<tr><td><strong>Grok Build 2.x</strong> · <code>xai.grok</code></td><td><code>wefton login grok</code></td></tr>
<tr><td><strong>GitHub Copilot CLI</strong> · <code>github.copilot</code></td><td><code>wefton login copilot</code></td></tr>
<tr><td><strong>pi</strong> · <code>pi.pi</code></td><td><a href="docs/api-routes.md">Set up an API route</a></td></tr>
</table>

**You can use just Codex.** One session leads and another writes the code. Once you allow reviews by the same provider ([`review.diversity`](docs/review.md#who-reviews)), a third Codex session can review the change.

## Safety and boundaries

By default, each AI works on its own copy in a sandbox with [network access you can restrict](docs/sandbox.md#choose-a-narrower-network). [Prompts sent to your model provider](docs/sandbox.md#what-can-leave-your-machine) may include code and the contents of files shared read-only with `wefton home open`. wefton never pushes or deploys.

## Documentation

<table>
<tr><th width="430">Use wefton</th><th width="430">Maintenance and development</th></tr>
<tr><td>

- [From installation to your first merge](docs/first-task.md)
- [Install with your AI](INSTALL_FOR_AGENTS.md) · [Features](docs/features.md)
- [Roles](docs/roles.md) · [Settings](docs/settings.md) · [Shared skills](docs/skills.md)
- [Batch commands](docs/batch.md) · [Browser](docs/browser.md) · [Experiments](docs/experimental.md)

</td><td>

- [Troubleshooting](docs/troubleshooting.md) · [Backups](docs/data-folder.md#backups) · [Uninstall](docs/data-folder.md#uninstall)
- [Build](CONTRIBUTING.md#build-and-check) · [Package](docs/release-checklist.md#package) · [Verify a release](docs/release-verification.md)
- [Report a security issue](SECURITY.md) · [Release notes](CHANGELOG.md)
- [Apache-2.0 license](LICENSE) · [NOTICE](NOTICE)

</td></tr>
</table>

<p align="center">Try it yourself: <a href="docs/first-task.md#ask-for-a-bug-fix">Fix a signup form that rejects leap day birthdays</a></p>
