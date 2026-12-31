# Experimental

[繁體中文](experimental.zh-TW.md)

These parts are in the program and have tests, but they need more than a fresh installation or have had little real use. They may change. `wefton help` marks a command that is experimental as a whole.

| Part | Commands | What it needs, what to know |
|---|---|---|
| Pictures, sound and video in a library | `wefton library index` | further model files; video also needs `ffmpeg` |
| Model reading of scanned pages | `wefton library index` | only with a PDFium library you provide (not shipped); then uses turns of your plans, default 20 per run, adjustable by project. A run flag can only lower it ([limits](library.md)) |
| Wiki | `wefton library wiki` | Build pages from library sources with citations. Check the spending limit with `wiki status`. |
| Optimizer | `wefton optimize` | first-review summary works without any file; paired tests are not active in this version ([how](optimizer.md)) |
| Tool servers (MCP) for agents | `wefton mcp-server propose` | A person can propose and approve the same server. An agent needs someone else to decide its proposal. The server must be one program file that needs nothing else from your home folder. Servers that start through `npx` or `uvx` are not supported yet. They are offered as tools to Codex workers only. Secrets or the project, never both: a server with `--env` values gets no project access, and one with project access gets no secrets, so code the agent can edit can never run with your secrets. |
| Other programs that speak ACP | `wefton runtime community add` | Third-party agents exchange tasks and replies over Agent Client Protocol (ACP). Verify the program yourself. ([how](community-runtime.md)) |
