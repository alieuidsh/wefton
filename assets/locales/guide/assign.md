# 指派任務

已有任務就用 `--seat` 開空席位，不要再給任務名稱。開完工作席位，立刻照佇列提示開一個審查席位。選已登入、還有額度、沒參與修改的廠商。工作者詢問要不要拆分時，可回覆讓原工作者繼續，或另開各部分的任務並取消原任務。

工作說明上限為 4,096 位元組。長篇規格或調查結果請放在儲存庫檔案、專案記憶或知識庫，在工作說明中註明出處。
代理身分一律填傳回的 agentId，包括已綁定的主控。席位名稱可用於指定代理、命名或傳訊。設定 WEFTON_PROJECT 後可省略專案，仍須指明執行者。請替換範例編號。
- `wefton task create --brief-file brief.md --tier T1 --project demo --actor agent:agent_lead` — 儲存一份工作說明。重送前先查是否已受理。
- `wefton agent spawn --name worker-1 --task-title "Export CSV" --project demo --actor agent:agent_lead` — 沒有空席位時建立一個。已有工作說明時省略任務內容。
- `wefton agent ask --agent worker-1 --task task-7 --project demo --actor agent:agent_lead` — 只派工一次。別用來指派審查者。要另開對話，才把 `--context` 設成 `fresh`。
- `wefton task set-due task-7 +4h --project demo --actor agent:agent_lead` — 設定實際期限。避免製造不必要的急迫感。

其他 `wefton guide` 主題 — [交接主控權](lease.md), [分派多項任務](dispatch.md), [追蹤承諾](promises.md).
