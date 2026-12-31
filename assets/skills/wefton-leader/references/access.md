# A file or build host is missing

- `wefton home list --project demo` — Check existing grants. Do not infer write access.
- `wefton home open --project demo --actor human:you /srv/shared` — Share the minimum approved folder. Never expose a whole home.
- `wefton home close --project demo --actor human:you /srv/shared` — Withdraw a finished grant. Check active users first.

More topics for `wefton guide` — [Limits and private files](limits.md).
