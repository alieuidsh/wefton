# Files of a project that agents do not see

Some files of a project are loaded by a command-line program by itself when it starts:
its settings, hooks, plugins, tool servers or model endpoint. In a project that nobody has
read, such a file must not change what the program is, so wefton hides it from its agents.

Hidden, judged from the project root at any depth:

- settings files wherever they lie: `.mcp.json`, `.vscode/mcp.json`, `.github/mcp.json`,
  `.github/lsp.json`, `project-mcp-runtimes.json`, `opencode.json`, `opencode.jsonc`,
  `.envrc`, and `plugins.json` at the project root only;
- files that replace or extend a program's own system prompt: `.pi/SYSTEM.md`,
  `.pi/APPEND_SYSTEM.md`;
- everything in a command-line folder (`.claude`, `.codex`, `.agents`, `.cursor`, `.gemini`,
  `.pi`, `.opencode`, `.grok`, `.github/copilot*`, `.github/hooks`, `.github/agents`, `.github/skills`,
  plugin folders and the like), except instruction files (`*.md`, `*.mdc`) whose front
  matter has only descriptive keys, and skills (`<folder>/skills/<name>/`) whose `SKILL.md`
  is such a file.

A link from one instruction file to another plain instruction file of the project (for
example `.claude/CLAUDE.md -> ../CLAUDE.md`) is left alone.

Any other link at one of these places must be a relative link to something inside the project;
otherwise nothing starts until it is replaced by a real file or folder, or removed. In a
repository with several projects whose link leads to a folder above, open that upper folder as
the project. Such a refusal is not tried again by itself: the message is marked FAILED, its
sender and the leader get the path and the way out once, and either of them sends it again with
`wefton message retry <id>`.

What a turn newly makes at such a place is an ordinary change of the project: it is in the
diff for the reviewer and hidden from the next start on. A report that changes or deletes a
hidden file is refused.

When a hidden file changed on the main branch, an agent cannot merge or rebase over that
change: git stops and changes nothing. A person does that merge outside the sandbox.

Hooks and plugins of a project are not run by wefton's agents in this release. A tool server
is given to wefton itself: `wefton mcp-server propose`, then `wefton mcp-server decide <id>`.
`wefton doctor` shows what is hidden in the current project.

Required checks are commands of the project that wefton runs for you, not agent turns; this
list is not applied to them.

On a Windows drive (WSL) a hidden name must be spelled as programs open it (lower case,
`SKILL.md`, `SYSTEM.md`); otherwise a turn that reads that folder does not start and names the file.

## Files that run on your own computer after a merge

A merged change can hold files that programs on your computer run or obey without being asked:
an editor (`.vscode/tasks.json`), git (`.husky/`), a build (`.cargo/config.toml`), a package
manager (`.npmrc`), your CI (`.github/workflows/`). The rule is the place: any path with a part
that starts with a dot.

- A task that adds, changes or removes such a file always gets a full review, also at tier T0
  or T1 and with `review.mode` `t3-only`. The review request names the files and what runs them.
- With `review.mode` `off`, or when you waive a review, nothing is forced. The files are named
  when the work is delivered, closed and promoted.
- A file that a link at such a place leads to counts like the place itself, over any number of links
  (`.husky -> tools/hooks`: a change of `tools/hooks/pre-commit`).
- A reviewer's own repair cannot change such a file.
- Not counted, as plain files outside of dot folders: `.gitignore`, `.dockerignore`,
  `.prettierignore`, `.eslintignore`, `.editorconfig`, and empty `.gitkeep` and `.keep` files.

Build files without a dot, such as `package.json`, `Makefile` or `build.rs`, are not covered,
and neither is a merge that you make without wefton.
