# A required check failed

Detected checks are required while the trial is pending. If none is required, use the printed project checks set command or require a named optional check.

Checks run offline even when the project has network access. A suite that needs a network connection fails the check. The definitions file must exist. Require only checks the project defines. Waive only a report held by required checks.
A Linux task brief can require a command against the reported commit with `acceptance: run: grep -q hello README.md`. Use plain acceptance text for a reviewer judgment.
- `wefton project checks show --project demo` — Inspect the actual commands. Never assume the default.
- `wefton project checks refresh --project demo --actor human:you` — Run the baseline on main. Skip for untrusted definitions.
- `wefton project checks set --file checks.json --project demo --actor human:you` — Replace approved definitions. Never discard unrelated checks.
- `wefton project checks require --check lint --project demo --actor human:you` — Require a tested check. Avoid untried checks.
- `wefton task waive-checks task-7 --reason "Verified manually" --project demo --actor agent:agent_lead` — Record an authorized exception. Never hide a failing change.
- `wefton task waive-dependency task-7 --depends-on task-6 --project demo --actor human:you` — Remove an obsolete dependency. Avoid skipping required work.

More topics for `wefton guide` — [Review and send back](review.md).
