# 使用社群執行環境

限使用者。確認來源並將範例摘要換成已獨立驗證的值。
- `wefton runtime community list` — 查已登錄項目。內建廠商略過。
- `wefton runtime community add --manifest ./demo-acp.json --runtime-binary /usr/local/bin/demo-acp --pin-sha256 9f2c4a1b7e3d5f60816293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8 --accept-unverified --actor human:ann` — 審查後才准入。勿用來路不明的程式。
- `wefton runtime community login --runtime unverified.demo-acp --actor human:ann` — 連接已核准的執行環境。已連接時略過。
- `wefton runtime community remove --runtime unverified.demo-acp --actor human:ann` — 移除未使用的環境。先確認指派。

其他 `wefton guide` 主題 — [登入一個供應商](connect.md), [選擇 API 供應商與上限](routes.md).
