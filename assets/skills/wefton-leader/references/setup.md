# Set up, sign in or change vendors

Before opening a project, explain that full network access includes the internet, local services and the LAN. Recommend it for subscription programs. To work offline set network to none in sandbox.json before opening. There is no later switch. Only the person decides whether to use `--confirm-unsigned-runtime` and `--unverified-updates` (`ask` or `auto`).

If admission refuses an unsigned runtime, leave the trust decision and any unverified update policy to the person. Follow the options printed by this build.
Person on the host. Use the returned project and agent IDs in place of demo and agent_lead. An agent must never claim the person’s identity.
Set `WEFTON_LANG` to `en` or `zh-TW` for CLI text. `WEFTON_DATA_DIR` specifies the data folder unless a command supplies the data-dir option. The setup skill chooser accepts `WEFTON_SKILLS_DIR`, a colon-separated list of directories on Linux or a semicolon-separated list on Windows.

- `wefton setup` — Initialize a new installation. Avoid repeating during active work.
- `wefton doctor --no-canary` — Inspect readiness. This skips the isolation test.
- `wefton login status` — Check the active provider. Avoid signing in twice.
- `wefton project open --name demo --repo . --actor human:you` — Register a new checkout. Reuse an existing project instead of reopening it.
- `wefton project move --project demo --repo . --actor human:you` — Reconnect the same checkout after a move. Use open for a new checkout.
- `wefton settings show --project demo` — Read effective values before changing them. Skip for task status.
- `wefton settings set review.diversity prefer --project demo --actor human:you` — Permit same-vendor fallback only with consent. It can miss shared blind spots.

More topics for `wefton guide` — [Sign in to one vendor](connect.md), [Use a community runtime](vendors.md), [Choose API providers and ceilings](routes.md), [Approve or retire a tool server](tools.md), [Check a Windows space](windows.md), [Maintain an installation](upkeep.md).
