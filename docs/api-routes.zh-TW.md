# API 路由：讓代理使用您自己的 API 金鑰

[English](api-routes.md)

API 路由讓代理以 API 金鑰工作，可以取代訂閱，也可以與訂閱並用。代理在 `pi`
這個程式中執行，由 wefton 自行下載並檢查。僅支援 Linux（Windows 請在 WSL2 中使用）。

若 Pi 回報 `pi_no_models`，請操作者檢查 API 路由。檢查單一執行檔並不會安裝 Pi。工作階段還會依據設定程式產生的收據驗證整個安裝目錄。缺少收據時會回報 `pi_folder_no_receipt`。

## 開始

1. 請本人在終端機執行 `wefton setup --runtime pi`，並對唯一的問題回答
   `y`（「pi is paid by use through your API key. Go on? [y/N]」）。
   這個「是」表示同意用按用量計費的 API 金鑰，設定會在同一次執行中完成。
   尚未儲存任何路由時設定仍會成功，最後一行會告知要儲存的金鑰
   （`Next: wefton api-route set ...`）；已儲存路由時則顯示就緒。
   使用 `--answers-file` 時，請將 `allowApiKeyModels` 設為 `"on"`。
   即使使用免費供應商或本機服務，預設答案也是「否」。
   代理永遠不能代答這個問題：它只會被告知請本人去執行那一行。
   儲存金鑰（步驟 2）不等於這個「是」。這個 Yes 涵蓋所有未表態的專案；
   本人關閉過的專案維持關閉。以內含 `allowApiKeyModels: "off"` 的答案檔
   （加確認）收回這個「是」，或在終端機執行 `wefton setup --runtime pi
   --actor human:<名稱>` 並回答 `n`。`setup fetch --runtime pi` 會問同樣的
   問題並以同樣方式保留「是」；`fetch --check` 永遠不問。
2. 儲存金鑰。金鑰只由人員輸入，輸入時不顯示，並存入 Linux 使用者的金鑰圈。
   以你的身分執行的任何程式都能在那裡讀到它，就像你自己的檔案；wefton 沙盒中的代理則不能。
   重新開機後 Linux 會清除金鑰：
   `wefton api-route set --provider openrouter --model <模型> --actor human:<名稱>`
   wefton 不認識的供應商還需要 `--base-url <https 位址>`。
   尚未執行設定時，回答會告知下一步要執行的設定指令。
3. 試用：`wefton api-route check --provider openrouter --actor human:<名稱>`
   最多送出三個會計費的請求，其中兩個可能重複傳送 17 KB 的提示來確認快取回報。
   這些請求共用一個回合的額度，並計入金鑰的每日 token 上限。
   用 `wefton api-route list` 查看今日用量和供應商回報的費用。
   token 上限無法保證最高金額。
4. 把工作交給代理：`wefton agent spawn ... --runtime pi.pi --model openrouter`
   `pi` 代理的模型就是路由的名稱。

路由、上限和試用檢查由本人以 `--actor human:<名稱>` 操作。
主控可以在既有上限內使用已設定的路由。

## 依順序使用多個供應商

```
wefton api-route route-add --route work --provider openrouter --model <id> --actor human:<名稱>
wefton api-route route-add --route work --provider groq --actor human:<名稱>
wefton api-route route-order --route work --provider groq --position 1 --actor human:<名稱>
```

使用 `--model work` 的代理會先用第一個項目。達到上限、收到 429 或伺服器出錯時，可能改試下一家。一般格式錯誤（400）或不支援的方法（405）會直接回報給呼叫端。每把已儲存的金鑰也是以自己名稱命名的路由；`all-keys`（也可輸入
`default`）是包含所有已儲存金鑰的路由。

## 上限是煞車，不是配給

| | 預設值 | 達到上限時 |
|---|---|---|
| 每把金鑰每日 | 20000000 token | 由下一個項目接手；都用完時工作等待 |
| 每條具名路由每日 | 無 | 免費模型繼續；否則工作等待 |
| 單一回合 | 3000000 token | 回合結束，工作等待調高上限 |

- 計入的是未快取的輸入、寫入快取的部分與輸出。快取輸入會顯示，但不計入。已知免費的
  模型（OpenRouter 的 `:free`）沒有上限。
- 用到每日上限的 80% 時，主控會收到一次通知。通知說的是 wefton 所設的上限，不是您在
  供應商的餘額。
- 等待換日的工作會在您電腦時鐘的午夜自動繼續；任何等待中的工作在調高上限後都會立即繼續。
  檔案與對話都會保留。
- 變更上限後，從下一個請求起生效，執行中的回合也一樣。
- 以一個指令調高或關閉：
  `wefton api-route route-limits --route openrouter --day-tokens 40000000 --actor <您>`、
  `--turn-tokens off`。
- 如果供應商不回報快取輸入，每一步都會全額計算，一般回合會接近 3000000 token。`check`
  會查出這一點，`list` 會顯示。

## 用量

`wefton api-route list`、`wefton status --human` 與 `wefton doctor` 顯示相同的數字：今日
token、其中的估計值、快取輸入，以及各路由在等待什麼。`wefton usage report --group-by provider`
依供應商顯示，`--group-by day` 依您電腦時鐘的日期顯示。供應商在回答中附上費用時，總和會標示為供應商回報；wefton 沒有價目表，也沒有
金額上限。

沒有得到完整回答的請求（逾時、中斷、無法讀取，或 wefton 本身結束）會以全部預留的數量計入，
也就是輸入加上最多可能的輸出，並標示為估計。

## 金鑰

金鑰留在主機上。代理的沙盒完全沒有網路：它只能以僅限本回合有效的憑證連到 wefton 的轉接，
由轉接加上金鑰，並且只送往與金鑰一起儲存的位址。不會跟隨重新導向。以
`HTTPS_PROXY`、`ALL_PROXY` 與 `NO_PROXY` 設定的代理伺服器會用於所有不在本機的供應商；`check`
會顯示其名稱。需要網路的工作請交給
其他程式。

`wefton api-route remove --provider <id> --actor <您>` 會移除路由及其金鑰。
