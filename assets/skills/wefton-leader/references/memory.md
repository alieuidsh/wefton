# Remember for the project

Entries are addressed by their recorded ID.
- `wefton project memory list --project demo` — Read shared decisions before adding one. Skip for personal notes.
- `wefton project memory add "Run tests with pnpm test" --project demo` — Keep a durable convention. Never store secrets or changing status.
- `wefton project memory remove mem-001 --project demo` — Remove a superseded entry by ID. Check its replacement first.
- `wefton context show --project demo --agent worker-1 --memory` — Inspect what the seat sees. Skip for editing memory.
- `wefton context set --project demo --agent worker-1 --context fresh` — Change a host default. Avoid abandoning useful context mid-task.
- `wefton context clear --agent worker-1` — Clear an unwanted default. Avoid if you mean to delete project memory.

More topics for `wefton guide` — [Reuse instructions or change a role](skills.md).
