# Find in code

Use the mounted index inside a turn. On the host, set WEFTON_PROJECT to the project ID. Check live files before relying on old hits. Use wefton's search in a sandboxed turn without your own tools, across several projects or libraries at once, or for office files, PDF and pictures; otherwise use your own search.
- `wefton find symbol handle_login` — Jump to definitions. For a string use text.
- `wefton find refs handle_login` — Locate uses. For calls only use callers.
- `wefton find callers handle_login` — Who calls this directly? Skip for data references.
- `wefton find callees handle_login` — Follow calls out. Skip for callers.
- `wefton find impact handle_login` — Trace indirect callers. Avoid for a single call site.
- `wefton find text "invalid login"` — Match literal text. Skip for approximate terms.
- `wefton find related "login error"` — Rank likely files. Verify matches before editing.
- `wefton find files "src/*.rs"` — Narrow by path. Skip for file contents.

More topics for `wefton guide` — [Read a large file or check an index](index.md), [Find in documents](docs.md).
