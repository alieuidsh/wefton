# Find in documents

Use three to six specific words in the documents’ language. If no passage answers, search the files directly. Inside a worker turn, library find asks the host over the turn channel. Use the default scope and omit `--limit` and `--byte-budget`. Registration and indexing belong on the host. The same search works directly in a Linux terminal. Use wefton's search in a sandboxed turn without your own tools, across several projects or libraries at once, or for office files, PDF and pictures; otherwise use your own search.
- `wefton library find "release approval rules"` — Read the best passages. Avoid whole questions.
- `wefton search "release approval" --source docs` — Search across allowed documents. Avoid when you know the exact file.
- `wefton library list --project demo` — See registrations. A listing alone cannot prove freshness.
- `wefton library status --project demo` — Check coverage before reindexing. Skip for code.
- `wefton library add --root docs --id manual --project demo` — Register approved files once. Exclude private material.
- `wefton library index manual --project demo` — Refresh changed sources. Check download policy first.
- `wefton library wiki status --project demo` — Check curated notes. Skip if there is no wiki.
- `wefton library remove manual --project demo` — Retire an obsolete library. Avoid for a refresh.

More topics for `wefton guide` — [Find in code](code.md).
