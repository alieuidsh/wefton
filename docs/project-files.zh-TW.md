# 代理看不到的專案檔案

專案中的某些檔案，命令列程式啟動時會自行載入：設定、掛鉤、外掛、工具伺服器或模型端點。
沒有人讀過的專案不得藉此改變程式，所以 wefton 對代理隱藏它們。

以專案根目錄為準、任何深度都適用：

- 不論位置的設定檔：`.mcp.json`、`.vscode/mcp.json`、`.github/mcp.json`、`.github/lsp.json`、
  `project-mcp-runtimes.json`、`opencode.json`、`opencode.jsonc`、`.envrc`，以及只限專案
  根目錄的 `plugins.json`；
- 取代或增補程式本身系統提示的檔案：`.pi/SYSTEM.md`、`.pi/APPEND_SYSTEM.md`；
- 命令列程式資料夾（`.claude`、`.codex`、`.agents`、`.cursor`、`.gemini`、`.pi`、
  `.opencode`、`.grok`、`.github/copilot*`、`.github/hooks`、`.github/agents`、`.github/skills`、外掛資料夾等）
  中的一切；例外是前置資料只含描述性欄位的指示檔（`*.md`、`*.mdc`），以及 `SKILL.md`
  屬於這種檔案的技能（`<資料夾>/skills/<名稱>/`）。

指示檔指向專案內另一個單純指示檔的連結（例如 `.claude/CLAUDE.md -> ../CLAUDE.md`）保持原樣。

這些位置上的其他連結必須是指向專案內部的相對連結；否則不會啟動，請改成真正的檔案或資料夾，
或刪除它。一個儲存庫含有多個專案、而連結指向上層資料夾時，請改以該上層資料夾作為專案開啟。
這種拒絕不會自動重試：訊息會標記為 FAILED，發送者與主控各收到一次路徑與處理方式，
兩者都可以用 `wefton message retry <id>` 重新傳送。

回合中在這些位置新建的檔案是專案的一般變更：審查者在差異中看得到，下次啟動起隱藏。
修改或刪除隱藏檔案的回報會被拒絕。

主分支上有隱藏檔案變更時，代理無法合併或重訂基底越過該變更：git 會停下且不改動任何內容。
請由人在沙盒外完成這次合併。

本版的 wefton 代理不執行專案的掛鉤與外掛。工具伺服器請交給 wefton：
`wefton mcp-server propose`，再 `wefton mcp-server decide <id>`。
`wefton doctor` 可查看目前專案中隱藏的內容。

必要檢查是 wefton 代為執行的專案指令，不是代理回合；此清單不套用於它們。

在 Windows 磁碟（WSL）上，要隱藏的名稱必須是程式開啟時的寫法（小寫、`SKILL.md`、`SYSTEM.md`）；
否則直接讀取該資料夾的回合不會啟動，並指出檔案。

## 合併後會在你電腦上執行的檔案

合併進來的變更可能帶有你電腦上的程式不經詢問就執行或遵從的檔案：編輯器
（`.vscode/tasks.json`）、git（`.husky/`）、建置（`.cargo/config.toml`）、套件管理員
（`.npmrc`）、你的 CI（`.github/workflows/`）。判斷依據是位置：路徑中有任何一段以點開頭。

- 新增、變更或移除這類檔案的任務一律接受完整審查，T0、T1 以及 `review.mode` 為 `t3-only`
  時也一樣。審查請求會列出檔案以及會由什麼執行。
- `review.mode` 為 `off`，或你免除審查時，不會強制審查；交付、結案與推進時會列出這些檔案。
- 這類位置的連結所指向的檔案，與該位置本身同等看待，經過多少個連結都一樣
  （`.husky -> tools/hooks`：變更 `tools/hooks/pre-commit`）。
- 審查者自己的修補不能變更這類檔案。
- 不計入的檔案（須為點資料夾之外的一般檔案）：`.gitignore`、`.dockerignore`、
  `.prettierignore`、`.eslintignore`、`.editorconfig`，以及空的 `.gitkeep` 與 `.keep`。

不以點開頭的建置檔（例如 `package.json`、`Makefile`、`build.rs`）不在範圍內，
你不透過 wefton 自行合併的內容也不在範圍內。
