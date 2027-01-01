# From installation to your first merge

[繁體中文](first-task.zh-TW.md) · [Back to the README](../README.md)

## Before you install

- We tested the [install steps](../README.md#install) on clean Ubuntu 22.04, 24.04 and 26.04 systems (x86_64). Other Linux distributions are untested. wefton warns that Git 2.34, the default on 22.04, is too old. We tested with Git 2.56.

  On Ubuntu 22.04, update Git before installing wefton.

  ```sh
  sudo add-apt-repository ppa:git-core/ppa && sudo apt update && sudo apt install -y git
  ```

- On Windows 11, follow the [WSL2 instructions](windows.md) to check your version. There’s no native release. wefton refuses projects under `/mnt/c` if they contain protected files such as `.env`.
- The quick install runs the downloaded script directly. To check it first, use the [step-by-step commands](../INSTALL_FOR_AGENTS.md) to verify the installer and Linux archive against the checksums from the same GitHub release. For [independent build verification](release-verification.md), verify the runtime list and both files before the final install command. Stop on any error.
- Your usual AI can walk you through installation. Handle `sudo`, sign-in and paid access yourself. Return to the checkout before running `wefton setup`. It can open the project, so [set any network restrictions](sandbox.md#choose-a-narrower-network) first.

## Setup and sign-in

1. **Choose your programs.** For Codex alone, just select Codex. wefton downloads a verified copy of each program, about 190 to 410 MB per provider. Your existing tools and settings stay untouched.
2. **Use [semantic search](library.md)?** You can describe what you need even if you don’t remember the exact words. Choose No to keep keyword search. With Yes, the next indexing run downloads ONNX Runtime from GitHub and a text model from Hugging Face, about 360 MB combined. Allow up to 900 MB with image and sound models. A search needs about 0.5 GB of free memory.
3. **Sign in separately for each subscription.** Run the command in the [table](../README.md#supported-coding-clis), such as `wefton login codex`. Open the printed link in your own browser and enter any code where the provider directs you. Keep codes and keys out of chat.

After sign-in, repeat `wefton setup` in your checkout. Then check progress.

```sh
wefton status
```

Follow the prompts until ready. Note the project ID starting with `proj_`. The [sandbox](sandbox.md) limits which files and services the AI can reach. The first completed task confirms that sign-in and the sandbox work together.

For a folder outside the project, ask the lead to consult `wefton home open --help` and share only what the AI needs to read. Even read-only files can be sent over the network.

### Download sources

| Program | Source |
|---|---|
| Codex and GitHub Copilot CLI | npm |
| Muse | Meta |
| Antigravity | Google Cloud Storage |
| Grok Build | xAI |
| pi | GitHub Releases |

## Ask for a bug fix

Give the AI coordinating the work (the lead) your project ID. Ask it to work in the same checkout and confirm the [network policy](sandbox.md#choose-a-narrower-network) in `project.sandbox`. For example, suppose a signup form rejects anyone born on leap day.

> Run `wefton guide` and follow the built-in instructions. Ask me before starting other AIs. Fix the birthday field so it accepts 2024-02-29 and rejects 2023-02-29. Keep the date format. Add and run tests for both cases. Use standard review and wait for me to approve the result before merging.

[Your lead takes it from here](features.md#give-the-lead-a-task). It writes the brief, lines up a worker and reviewer and sends the task once. The worker handles ordered work in steps, committing each, and continues automatically after naming any remaining work. It asks to split only when parts need different people, conflict, or cannot meet the brief’s limit, and never repeats an answered question.

If things go quiet, ask the lead whether the task is queued, waiting for your answer or finished. Don't send it again. The Linux runner can keep working after you close the terminal. Shutting down WSL stops it.

## What to check before merging

**Check which tests ran.** wefton runs tests offline in a separate copy, even when agents have network access. Ask the lead which [project checks are required](checks.md#the-trial). A failed required check can block the merge. Written criteria in the brief tell agents what to look for. To run an extra acceptance command, have the lead put it on a line starting with `acceptance: run:`.

**Who reviewed it?** The lead rates difficulty from T0 (lowest) to T3 (highest). Standard [review rules](review.md) depend on that rating.

| Difficulty | Standard review |
|---|---|
| T0 | Checks only. With no required checks or acceptance command, the change can go untested. |
| T1 | Every fifth report, plus every resubmission after a requested fix. |
| T2 (default), T3 | Every report. |

Changes to certain agent instructions also trigger review. Read the review even if the verdict is PASS. In one trial the lead deferred a requirement. The reviewer explicitly said it went unchecked and still gave a PASS.

**Now decide whether to merge.** Ask for the task ID, the commit tested, the check results and the review. Look at the test changes. Did both dates get tested? Did one go through and the other get rejected?

Closing a task doesn't merge it. wefton merges locally and won't push or deploy. Read the changes before running the code with your own permissions.

## Testing changes together

We tried wefton on a shopping cart. Codex changed the discount calculation. Muse changed the free shipping threshold. Antigravity reviewed both changes. The lead merged them locally through wefton and all eight tests passed.

In another trial, three changes passed separately and failed together. One renamed a function that the receipt code still called by its old name. The lead manually sent the receipt change back to Muse, its author, and merged the other two. The fix went through a second review before we merged it.

## What does it cost?

wefton itself is free. You pay for subscriptions or API use, including reviews and revisions. If you reach one provider's [limit](usage.md), only work that needs that provider waits.

**How many tokens did the team use?** We picked four small bugs and tried each three times with one agent and three times with a team. Each passed 96 of 96 hidden checks. The 12 reviews caught no additional defects. The team used 3.5 times as many tokens (units of text processed by a model).

These are our own small-scale tests, and we haven’t compared our approach with others on a public benchmark.
