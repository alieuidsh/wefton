# 停止、移交、繼續

派工時選 fresh 會另開對話，同一個任務也一樣。原工作目錄整份移開，暫存區和忽略的檔案也保留。先看回傳的位置和查看指令，原路徑接下來用的是新副本。

暫停執行後，進行中的回合會完成，新請求則等候。請使用者依狀態提示恢復，執行器會自動接手。先查目前請求及重試安排。將範例編號換成實際值。
- `wefton session stop --agent worker-1 --actor agent:agent_lead --project demo` — 停止一個工作階段。單一席位出問題無須停止專案。
- `wefton task hand-over task-7 --agent worker-2 --project demo --actor agent:agent_lead` — 將原任務移交空閒席位。勿重建任務。
- `wefton agent resume worker-1 --project demo --actor agent:agent_lead` — 恢復原負責席位。已移交時略過。
- `wefton setup --operation suspend-effects` — 限使用者暫停新請求，勿用來停止進行中的回合。
- `wefton status` — 暫停後請使用者依提示恢復。勿重新派工。
- `wefton runner resume` — 重新開機後恢復原本應執行的執行器。明確停止的專案會略過，請依執行器狀態顯示的啟動指令恢復。只暫停一個席位時略過。
- `wefton agent retire worker-1 --keep-refs --project demo --actor agent:agent_lead` — 停用已完成的席位。仍有工作時勿用。

其他 `wefton guide` 主題 — [工作停滯](stuck.md), [交接主控權](lease.md), [管理專案執行器](runner.md).
