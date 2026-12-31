# 暫離後繼續
讓執行器繼續運作。告知使用者專案和主控編號，再結束對話，工作會繼續。
執行器將成果、問題與警示排入收件匣。使用者回來時再開啟自己的代理。
- `wefton leader acquire --agent agent_lead --project demo --actor agent:agent_lead --ttl 900` — 續租或重新取得租約。若已有其他主控，先向使用者確認。
- `wefton inbox --project demo --actor agent:agent_lead` — 在新對話讀取通知。暫離時無需反覆查詢。
- `wefton runner status --project demo` — 查看執行狀態並依紀錄行動。勿重複派工。
