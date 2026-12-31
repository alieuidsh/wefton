# Read a large file or check an index

On Linux, search, relations and outline work directly in a terminal. For index-status set `WEFTON_AGENT_PROFILE` to `leader` or `host`. Inside a turn the runner supplies the role. Building an index needs the parser sandbox on the host.

- `wefton outline src/main.rs` — For files over 1,000 lines pick ranges first. Skip for short files.
- `wefton find outline src/main.rs` — List indexed symbols. Skip for unsaved edits.
- `wefton relations handle_login --kind callers --depth 2` — Trace two hops. Skip for text matches. For incomplete results, follow next_cursor with `--cursor` and check any stale hits against the source.
- `wefton index-status --repo demo` — Check both indexes from a turn or a host with the retrieval profile. Avoid a rebuild on a guess.
- `wefton index status --repo demo` — Compare indexed and current commits. Skip for document counts.
- `wefton index build --repo demo --repo-root .` — Build on the host from the repo root. Skip if current.
- `wefton index verify --repo demo` — Check integrity after errors. Avoid on every query.
- `wefton index prune --repo demo` — Reclaim old generations. Avoid during recovery.

More topics for `wefton guide` — [Find in code](code.md).
