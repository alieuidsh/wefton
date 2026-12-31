# Who takes a change from assignment to merge?

| Tool | Stars | Who steers | Sandbox by default | Cross-vendor review before merge | Who merges | Systems | Desktop / phone | Licence |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| **wefton** | Just launched | Your lead AI | ✓¹ | Preferred² | wefton, locally³ | Linux / WSL2 | — / — | [Apache-2.0](../LICENSE) |
| **Orca** | 226k | You or AI | Not stated | Not stated | Not stated | Linux / macOS / Windows | ✓ / ✓ | MIT |
| **Paperclip** | 126k | You or AI | By setup | Not stated | Not stated | Not stated | Web / ✓ | MIT |
| **T3 Code** | 118k | You or AI | —⁴ | Not stated | AI via PR⁴ | Linux / macOS / Windows | ✓ / ✓ | MIT |
| **Ruflo** | 86k | AI team | Not stated | Not stated | Not stated | Linux / macOS / Windows | Not stated | MIT |
| **Multica** | 62k | You | Not stated | Not stated | You decide | Linux / macOS / Windows | ✓ / iOS⁵ | Multica |
| **Herdr** | 57k | You or AI | Not stated | Not stated | Not stated | Linux / macOS / Windows | ✓ / ✓ | Apache-2.0 (TUI) |
| **Paseo** | 29k | You or AI | Not stated | Optional | You (manual) | Linux / macOS / Windows | ✓ / ✓ | Apache-2.0 |
| **cmux** | 29k | You or AI | Not stated | Not stated | Not stated | macOS | ✓ / iOS⁶ | GPL-3.0+⁶ |
| **Vibe Kanban** (winding down) | 29k | You | Not stated | Not stated | You via PR | Not stated | Web / Not stated | Apache-2.0 |
| **Symphony (OpenAI)** | 29k | Service | By setup⁷ | Not stated | AI on approval⁷ | Linux / macOS⁷ | Web / Not stated | Apache-2.0 |
| **Gas Town** | 19k | Mayor | Not stated | Not stated | Refinery⁸ | Linux / macOS / Windows⁸ | Web / Not stated | MIT |
| **Omnigent** | 12k | You or AI | ✓ Linux / macOS⁹ | Yes with Polly | You with Polly | Linux / macOS / Windows | ✓ / ✓ | Apache-2.0 |
| **One AI with subagents** | Varies | Parent AI | ✓ Codex¹⁰ | Not stated | Not stated | Linux / macOS / Windows | By tool¹⁰ | By tool¹⁰ |

The 12 projects below wefton run or coordinate multiple coding agents. We ranked them by exact GitHub star counts on 2026-12-31 and display whole thousands. Stars don’t count users. Published usage figures cover different periods and platforms.

[Herdr](https://herdr.dev/blog/connecting-the-machines/) reported over 700,000 downloads in September. On December 29, [Paseo](https://paseo.sh/blog/first-year-of-paseo) reported about 2 million GitHub release downloads and 35,000 monthly active mobile users. [Vibe Kanban](https://vibekanban.com/) cites over 30,000 active users without specifying a period.

✓ means yes, — means no, and “Not stated” means the sources below leave it open. A Git worktree separates edits. A sandbox limits access to the host. [繁體中文](comparison.zh-TW.md)

1. **wefton** puts every Linux worker in a [sandbox](sandbox.md). Workers have network access by default. [Project checks](checks.md) run offline.
2. **wefton** sends every T2 and T3 task for [review](review.md) by default. It prefers another vendor and asks you if you have just one.
3. **wefton** waits for the required checks and review to pass, then merges on this machine at the lead’s command.
4. **T3 Code** defaults to Full access within project and provider limits. A changed branch tip requires a fresh look at the PR.
5. **Multica** requires you to build the iPhone app from source.
6. **cmux** offers an iPhone beta. GPL-3.0-or-later covers the terminal. Specified server components use BSL 1.1.
7. For **Symphony**, the systems column covers prebuilt Elixir binaries. The merge step follows the README demo.
8. **Gas Town** merges changes that pass batch checks. The full tmux workflow on Windows needs WSL.
9. **Omnigent** uses bubblewrap on Linux and Seatbelt on macOS for native terminal sessions. Windows has process limits.
10. **One AI with subagents** — Local Codex uses an OS sandbox. Claude Code’s shell sandbox is opt-in. See each tool’s apps and licence in the details below.

## When to choose another tool

- **Orca** — Report a bug in Slack and inspect the tested pull request alongside the terminal.
- **Paperclip** — Assign goals to a team of agents and track spending against a budget.
- **T3 Code** — Watch a pull request and have an agent fix failing checks.
- **Ruflo** — Give Claude Code or Codex a team of specialists that share memory.
- **Multica** — Share coding agents with teammates and review each diff on the issue.
- **Herdr** — Resume work in the same terminal panes across machines after a disconnect.
- **Paseo** — Pick up the same session on your phone and check progress away from your desk.
- **cmux** — Jump straight to the Mac terminal pane where an agent needs you.
- **Vibe Kanban** — Review an existing board’s changes inline and preview the app. The company is closing and the community will maintain the code.
- **Symphony (OpenAI)** — Let a service pick up Linear issues and bring back PRs with test results.
- **Gas Town** — Check a queue of changes in batches and split up any batch that fails.
- **Omnigent** — Set a spending limit or restrict which tools several agents can use.
- **One AI with subagents** — Have Codex or Claude Code investigate a small bug from several angles and bring you one answer.

## Where wefton falls short

- You need Linux or WSL2. There’s no desktop or phone app.
- Claude Code can lead, but this version can’t send it coding tasks.
- On small jobs, extra rounds of coordination and review can cost more tokens.
- The project is new and has no public benchmark yet.

## Evidence and corrections

Read on **2026-12-31**. We compared documented workflows without running the products against each other. Version links point to the latest releases observed that day. The main documentation can describe newer features.

The wefton team run on 2026-12-30 (build 31ba58f66d) used Codex and Muse as writers and agy as reviewer. In a later run a failing combined check kept the main branch unchanged. Two changes landed together and the third went back for revision and another review. In standard mode, new tasks defaulted to level T2 and went to review. Lower levels could skip it. The worker visibility probe used a stand-in.

If a row has changed, please open an issue with the affected workflow and a link to the current documentation.

- **Orca** · [README](https://github.com/stablyai/orca) · [Licence](https://github.com/stablyai/orca/blob/main/LICENSE) · [v1.4.327](https://github.com/stablyai/orca/releases/tag/v1.4.327)
- **Paperclip** · [README](https://github.com/paperclipai/paperclip) · [Licence](https://github.com/paperclipai/paperclip/blob/master/LICENSE) · [v2026.1221.0](https://github.com/paperclipai/paperclip/releases/tag/v2026.1221.0)
- **T3 Code** · [README](https://github.com/pingdotgg/t3code) · [Permissions](https://github.com/pingdotgg/t3code/blob/main/docs/user/permission-modes.md) · [PR](https://github.com/pingdotgg/t3code/blob/main/docs/user/source-control.md) · [Agents](https://github.com/pingdotgg/t3code/blob/main/docs/user/outside-agents.md) · [Licence](https://github.com/pingdotgg/t3code/blob/main/LICENSE) · [v0.1.18](https://github.com/pingdotgg/t3code/releases/tag/v0.1.18)
- **Ruflo** · [README](https://github.com/ruvnet/ruflo) · [Licence](https://github.com/ruvnet/ruflo/blob/main/LICENSE) · [v3.88.6](https://github.com/ruvnet/ruflo/releases/tag/v3.88.6)
- **Multica** · [README](https://github.com/multica-ai/multica) · [Licence](https://github.com/multica-ai/multica/blob/main/LICENSE) · [v0.19.1](https://github.com/multica-ai/multica/releases/tag/v0.19.1)
- **Herdr** · [README](https://github.com/herdrdev/herdr) · [Systems](https://herdr.dev/tui/docs/install/) · [Apps](https://herdr.dev/) · [Licence](https://github.com/herdrdev/herdr/blob/master/LICENSE) · [v0.9.5](https://github.com/herdrdev/herdr/releases/tag/v0.9.5)
- **Paseo** · [README](https://github.com/getpaseo/paseo) · [Review](https://paseo.sh/docs/orchestration-workflows) · [Security](https://paseo.sh/docs/security) · [Platforms](https://paseo.sh/download) · [Licence](https://github.com/getpaseo/paseo/blob/main/LICENSE) · [v0.23.2](https://github.com/getpaseo/paseo/releases/tag/v0.23.2)
- **cmux** · [README](https://github.com/manaflow-ai/cmux) · [Licence](https://github.com/manaflow-ai/cmux/blob/main/LICENSE) · [v0.65.2.2](https://github.com/manaflow-ai/cmux/releases/tag/v0.65.2.2)
- **Vibe Kanban** · [README](https://github.com/BloopAI/vibe-kanban) · [Guide](https://www.vibekanban.com/docs/getting-started) · [Announcement](https://vibekanban.com/blog/shutdown) · [Licence](https://github.com/BloopAI/vibe-kanban/blob/main/LICENSE) · [v0.1.48.1796459290](https://github.com/BloopAI/vibe-kanban/releases/tag/v0.1.48.1796459290)
- **Symphony (OpenAI)** · [README](https://github.com/openai/symphony) · [Specification](https://github.com/openai/symphony/blob/main/SPEC.md) · [Elixir](https://github.com/openai/symphony/blob/main/elixir/README.md) · [Licence](https://github.com/openai/symphony/blob/main/LICENSE) · [v0.0.3](https://github.com/openai/symphony/releases/tag/v0.0.3)
- **Gas Town** · [README](https://github.com/gastownhall/gastown) · [Licence](https://github.com/gastownhall/gastown/blob/main/LICENSE) · [v1.2.1](https://github.com/gastownhall/gastown/releases/tag/v1.2.1)
- **Omnigent** · [README](https://github.com/omnigent-ai/omnigent) · [Agent configuration](https://github.com/omnigent-ai/omnigent/blob/main/docs/AGENT_YAML_SPEC.md) · [v0.27.0](https://github.com/omnigent-ai/omnigent/releases/tag/v0.27.0)
- **Codex** · [README](https://github.com/openai/codex) · [Subagents](https://developers.openai.com/codex/subagents/) · [Sandbox](https://developers.openai.com/codex/agent-approvals-security/) · [Desktop](https://developers.openai.com/codex/app/) · [Licence](https://github.com/openai/codex/blob/main/LICENSE) · [rust-v0.180.0](https://github.com/openai/codex/releases/tag/rust-v0.180.0)
- **Claude Code** · [README](https://github.com/anthropics/claude-code) · [Subagents](https://code.claude.com/docs/en/sub-agents) · [Sandbox](https://code.claude.com/docs/en/sandboxing) · [Remote Control](https://code.claude.com/docs/en/remote-control) · [Licence](https://github.com/anthropics/claude-code/blob/main/LICENSE.md) · [v2.1.358](https://github.com/anthropics/claude-code/releases/tag/v2.1.358)

## Workflow details

<details>
<summary>wefton</summary>

The lead assigns work and requests a local merge. You can require a different vendor for review. wefton records any exception.
In the team run, wefton replayed a reviewed change on the new main branch and ran the project check again before merging.
In the Linux visibility test, the worker could read its copy but couldn’t see the test file outside it.

</details>

<details>
<summary>Orca</summary>

You or an agent can start workers. Each worktree can have a cloud VM.
The Slack bot returns a pull request. The documentation leaves the final merge decision and its conditions open.

</details>

<details>
<summary>Paperclip</summary>

Paperclip can assign work to Claude Code and Codex. You can set approval stages and spending limits. Sandbox support depends on the adapter and runtime.

</details>

<details>
<summary>T3 Code</summary>

You or an outside agent can start a thread. An agent can watch a pull request and respond when a check fails.

</details>

<details>
<summary>Ruflo</summary>

Ruflo connects through MCP. Agents can follow a hierarchy or coordinate as peers. The local WebAssembly sandbox is a feature of the ruflo-agent package.

</details>

<details>
<summary>Multica</summary>

By default the agent posts its result as a comment and moves the issue to review. A person decides what ships. The Multica License adds conditions to Apache 2.0 on hosting, commercial embedding and branding.

</details>

<details>
<summary>Herdr</summary>

You can steer the terminal panes yourself or have agents open panes and prompt each other.
The licence in the table covers the terminal project.

</details>

<details>
<summary>Paseo</summary>

You can ask an agent to coordinate work and choose profiles from different providers for review.
In the manual workflow, you inspect diffs, test branches and decide what to merge. You can use the desktop app, a browser or a phone.

</details>

<details>
<summary>cmux</summary>

cmux can show Claude Code teammates in separate panes and highlight the one waiting for input. You can pair an iPhone with the Mac to reconnect to terminals.

</details>

<details>
<summary>Vibe Kanban</summary>

Each workspace has a branch, terminal and development server. You can send comments back to the agent before opening a PR. The README announces a sunset. The linked announcement says the company is closing and the open source project will continue under community maintenance.

</details>

<details>
<summary>Symphony (OpenAI)</summary>

The demo starts agents from Linear and shows CI status and review feedback before acceptance. The specification leaves sandbox policy to each implementation. The Elixir preview includes a dashboard and targets trusted environments.

</details>

<details>
<summary>Gas Town</summary>

The Mayor coordinates workers. The Refinery tests batches, splits failing ones and merges changes that pass.
Docker is an option. You can monitor work on a web dashboard.

</details>

<details>
<summary>Omnigent</summary>

You can mix agents in one session and ask one vendor’s agent to review another’s work.
Windows process limits don’t provide the same file and network isolation as the Linux and macOS wrappers.
You can connect from a browser, the Mac app or a phone.
The Polly example delegates work across worktrees, sends each diff to a different vendor for review and leaves the merge to you.

</details>

<details>
<summary>One AI with subagents</summary>

Codex and Claude Code can delegate research and collect the answers in the original conversation.
Codex has a desktop app. The sources don’t specify phone control for this workflow. Claude Remote Control works in a browser and on phones.
The Codex CLI uses Apache-2.0. Claude Code uses Anthropic’s terms.

</details>
