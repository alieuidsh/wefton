# Words used in the zh-TW message tables

The tables beside this file (`text/*.json`) hold one English template and its
Traditional Chinese (Taiwan) form per key. Keep to these words; add a row when a
new term needs a fixed word.

| English | 中文 |
|---|---|
| project / task / agent / seat | 專案 / 任務 / 代理 / 席位 |
| worker / leader / reviewer / researcher / dispatcher / runner | 工作者 / 主控 / 審查者 / 研究員 / 派工員 / Runner |
| review / verdict / report / rework | 審查 / 審查結果 / 回報 / 重做 |
| check / required check / waive / verify | 檢查 / 必要檢查 / 豁免 / 驗證 |
| dispatch / brief / message / reply / inbox | 派工 / 工作說明 / 訊息 / 回覆 / 收件匣 |
| semantic search / keyword search / subagent | 語意搜尋 / 關鍵字搜尋 / 子代理 |
| turn / session / run | 回合 / 工作階段 / 執行 |
| sandbox / worktree / copy / repository / branch / commit / ref | 沙盒 / 工作樹 / 副本 / 儲存庫 / 分支 / commit / 參照 |
| data directory / directory / folder / file / path | 資料目錄 / 目錄 / 資料夾 / 檔案 / 路徑 |
| runtime / runtime list / manifest / plugin / skill / library / index | 執行環境 / 執行環境清單 / 清單檔 / 外掛 / 技能 / 知識庫 / 索引 |
| model / model catalog / vendor / provider / gateway / effort / tier | 模型 / 模型清單 / 廠商 / 供應商 / 閘道 / 推理強度 / 層級 |
| sign in / credential / auth token / LLM token / key / idempotency key | 登入 / 憑證 / 權杖 / token / 金鑰 / 識別鍵 |
| signature / digest / attestation / envelope / sealed / archive | 簽章 / 雜湊 / 證明 / 封套 / 封緘 / 封存檔 |
| quota / usage / budget | 配額 / 用量 / 預算 |
| setup / settings / command / option / argument / value / field | 設定 / 設定 / 指令 / 選項 / 參數 / 值 / 欄位 |
| record / audit / ledger / chain head / evidence / snapshot / backup / restore | 紀錄 / 稽核 / 帳冊 / 鏈頭 / 佐證 / 快照 / 備份 / 還原 |
| held / refused / invalid / missing / not found / unavailable / unsupported / failed | 暫停 / 拒絕 / 無效 / 缺少 / 找不到 / 無法使用 / 不支援 / 失敗 |
| unconfirmed / stale / conflict / timed out / limit / ticket | 無法確認 / 已過期 / 衝突 / 逾時 / 上限 / 工單 |
| lease / lock / claim / fence / epoch / owner | 租約 / 鎖定 / 認領 / 圍欄 / 週期編號 / 擁有者 |
| actor / human / principal / grant / approve / policy | 操作者 / 使用者 / 身分 / 授權 / 核准 / 政策 |
| process / process tree / cleanup / schema / context / request | 行程 / 行程樹 / 清理 / 結構描述 / 上下文 / 要求 |

Style: natural Taiwanese wording, short; say what happened and what to do next.
Full-width punctuation in Chinese sentences, a space between Chinese and Latin
words or numbers. Never translate command lines, option names, file names,
identifiers, reason codes, JSON keys, environment variables or product names.
Every `{placeholder}` of the English must appear in the Chinese.
