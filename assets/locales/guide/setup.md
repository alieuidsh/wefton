# 設定、登入或更換供應商

開啟專案前先告知使用者，預設能連網際網路、這台電腦上的服務和區域網路。用訂閱方案建議維持預設。要斷網請在開啟專案前把 sandbox.json 的 network 設成 none，之後沒有指令可以改。是否使用 `--confirm-unsigned-runtime` 和 `--unverified-updates`（`ask` 或 `auto`）由本人決定。

執行環境缺少簽章而遭拒時，信任決定及未驗證更新政策交由使用者處理。依本版本列出的選項操作。
由使用者在主機執行。將 demo 和 agent_lead 換成傳回的專案與代理編號。代理不得冒用使用者身分。
使用 `WEFTON_LANG` 選擇 `en` 或 `zh-TW`。未在指令指定資料目錄時，`WEFTON_DATA_DIR` 指定其位置。設定流程也可使用 `WEFTON_SKILLS_DIR` 列出技能目錄，Linux 用冒號分隔，Windows 用分號分隔。

- `wefton setup` — 初始化安裝。工作期間勿重做。
- `wefton doctor --no-canary` — 檢查就緒狀態。此指令略過隔離測試。
- `wefton login status` — 確認供應商。避免重複登入。
- `wefton project open --name demo --repo . --actor human:you` — 登錄新儲存庫。已有專案就沿用。
- `wefton project move --project demo --repo . --actor human:you` — 搬移原有的儲存庫後重新連結。新的儲存庫請用 open。
- `wefton settings show --project demo` — 變更前查生效值。任務狀態請另查。
- `wefton settings set review.diversity prefer --project demo --actor human:you` — 僅在同意後允許同廠商備援。可能有共同盲點。

其他 `wefton guide` 主題 — [登入一個供應商](connect.md), [使用社群執行環境](vendors.md), [選擇 API 供應商與上限](routes.md), [核准或停用工具伺服器](tools.md), [檢查 Windows 空間](windows.md), [維護安裝](upkeep.md).
