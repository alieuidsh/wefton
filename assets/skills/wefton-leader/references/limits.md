# Limits and private files

- `wefton project limits show --project demo` — Check policy first. Skip for vendor balances.
- `wefton settings show --project demo` — List the settings, current values and what can change them. See space usage separately.
- `wefton project limits spaces --project demo` — Compare space usage. Avoid treating quotas as free disk.
- `wefton project limits set runner.memory_floor_mb=1024 --project demo --actor human:you` — Set a host reserve with permission. Avoid disabling safeguards.
- `wefton red-list list --actor human:you` — Person checks machine exclusions. Built-in rules still apply.
- `wefton red-list add "**/private/**" --project demo --actor human:you` — Hide a path on this machine. Avoid patterns that hide the whole repo.
- `wefton red-list remove "**/private/**" --project demo --actor human:you` — Remove only an obsolete user rule. Never assume this grants access.
- `wefton settings set search.meaning on --actor human:you` — Person or controlling leader. The next index downloads about 360 MB. Leave off without download approval.

More topics for `wefton guide` — [A file or build host is missing](access.md), [Check a Windows space](windows.md), [A required check failed](checks.md).
