# 必要檢查失敗

試跑中的檢查算必要檢查。若沒有必要檢查，請依提示設定清單，或將一項選用檢查改為必要檢查。

即使專案允許連網，檢查仍在離線環境執行。需要網路的測試會導致檢查失敗。
在 Linux 上，工作說明可用 `acceptance: run: grep -q hello README.md` 要求針對所回報的 commit 執行命令。交由審查者判斷的條件用一般文字描述。
- `wefton project checks show --project demo` — 先查實際指令。勿假定預設值。
- `wefton project checks refresh --project demo --actor human:you` — 在主線測基準。勿執行不可信的定義。
- `wefton project checks set --file checks.json --project demo --actor human:you` — 替換核准的定義。勿遺漏其他檢查。
- `wefton project checks require --check lint --project demo --actor human:you` — 將已試行的檢查列為必要。勿直接強制新項目。
- `wefton task waive-checks task-7 --reason "Verified manually" --project demo --actor agent:agent_lead` — 記錄核准的例外。勿掩蓋失敗。
- `wefton task waive-dependency task-7 --depends-on task-6 --project demo --actor human:you` — 解除已過時的相依性。勿跳過必要工作。

其他 `wefton guide` 主題 — [審查與退回](review.md).
