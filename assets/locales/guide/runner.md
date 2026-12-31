# 管理專案執行器

- `wefton runner watchdog --project demo --actor human:you` — 僅在支援監督功能的版本使用。勿重複啟動。
- `wefton runner start --project demo --actor human:you --daemon` — 需要時啟動背景服務。通常排程會自動啟動。
- `wefton runner run --project demo --actor human:you --once` — 處理一輪。避免與執行中的服務競爭。
- `wefton runner stop --project demo --actor human:you` — 停止專案排程。單一代理暫停時勿用。
- `wefton session run --agent worker-1 --project demo --actor human:you --once` — 執行一次獲授權的工作階段。主控勿冒充工作者。

其他 `wefton guide` 主題 — [工作停滯](stuck.md).
