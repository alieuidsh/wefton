# 技能

技能是一個資料夾，內有 `SKILL.md`（開放的 Agent Skills 格式）與它需要的檔案：腳本、參考資料、範本。wefton 只把主控或本人核准的技能交給專案的代理。

兩個 `add` 指令擇一使用。第一個適用所有角色，第二個只給工作者。將 `<actor>` 換成 `human:<name>` 或主控的 `agent:<agent-id>`。先用 `route` 確認能找到技能。要撤銷核准時才執行最後一行。

```sh
wefton skill add ./skills/pdf-tables --project <id> --actor <actor>
wefton skill add ./skills/pdf-tables --project <id> --actor <actor> --for worker
wefton skill list --project <id>
wefton skill route --project <id> --task "extract pdf tables"
wefton skill remove pdf-tables --project <id> --actor <actor>
```

- **核准的內容**是整個資料夾當下的樣子。檔案變更後，重新加入前代理不會取得該技能；第一次檢查到變更時，主控會收到一次通知（`skill list` 隨時會顯示）。
- **格式**：`SKILL.md` 開頭有 `name`（與資料夾同名，使用小寫字母、數字、連字號，開頭須為字母或數字）與 `description`（最多 1024 字元）。請寫出功能與使用時機，搜尋會讀這些字詞。最多 512 個檔案、8 MiB，不可有連結（包含硬連結）。`.git` 不包含在內。
- **資料夾位置**：專案內，或你自己的資料夾。不可在程式的登入資料夾（例如 `~/.codex`）；請先複製出來。核准只屬於一個專案。
- **誰取得哪些**：派工員可為任務指定最多 8 個技能。未指定時，wefton 以任務的字詞比對名稱與描述。專案設定中的 `skills.link_top_k` 限制自動挑選的數量（1 到 8，預設 6）。延續對話時沿用先前的選擇。這些設定不會隱藏其他已核准且符合角色的技能。
- **提議**：代理不能核准技能。它在報告寫 `Proposal: skill <資料夾>: <理由>`，主控會收到可直接執行的命令。

## 如何找到其他技能

每回合開始前，wefton 會比對整個資料夾與核准時的雜湊。該席位可用的技能在 40 個以內時，角色內容會逐行列出每個技能的名稱、簡介與路徑。超過 40 個時，先列出挑選的技能，再用一行依名稱排序列出其餘技能。這行最多 4,608 位元組，放不下的會標示數量。

即使任務的用詞完全不符，代理仍可列出 `/opt/wefton/other-skills/`，將 `NAME` 換成技能名稱，讀取 `/opt/wefton/other-skills/NAME/SKILL.md` 和同一資料夾的檔案。派工員也能看到其他角色的技能目錄，以便指派，但無法開啟那些專屬資料夾。

## 挑選的技能

每一回合取得全新的唯讀副本。不會寫入你自己的資料夾，也不會寫入專案的 Git。

| 程式 | 讀取技能的位置（在它的沙盒內） |
| --- | --- |
| Codex、Muse、Copilot | `~/.agents/skills` |
| Grok | `~/.grok/skills` |
| pi | `/opt/wefton/skills`，透過它的 `--skill` 選項 |
| Antigravity | `/opt/wefton/agy-skills/.agents/skills`，透過 `--add-dir` 傳入的唯讀工作區；斜線命令仍然關閉 |
| 社群程式 | 角色內容中的說明與路徑 |

`~` 是代理在沙盒內自己的資料夾，不是你的。挑選的技能也會放在各沙盒的 `/opt/wefton/skills`。Windows 上的代理目前還沒有技能。
