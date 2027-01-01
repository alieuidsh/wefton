# 一次執行多個指令

[English](batch.md)

在主機上用 `wefton batch -`。先設定專案和身分，或在每行加上對應的選項。需要指定資料目錄時，請把 `--data-dir` 加在批次指令上。每個指令的權限照常檢查。

```sh
printf '%s\n' \
  "task create --brief-file 'fix login.md' --request-id create-42" \
  'agent ask --agent worker1 --task @1.taskId --request-id ask-42' \
  'wait --timeout 30' | wefton batch - --request-id handoff-42
```

每行開頭可加 `wefton`。引號可保留空格，空行和 `#` 註解會略過。可以從殼層用管線送入整份清單。清單內的指令不支援管線、重新導向或殼層變數。用完整引數 `@1.taskId` 取得第 1 行 JSON 回覆的頂層純量欄位。計算行號時包含空行和註解。執行前先檢查整份清單。若欄位只能在執行時確認，缺少時會停止使用該欄位的指令。輸入上限為 256 KiB、100 個指令，每個指令最多 64 個引數，每個引數最多 8 KiB。

也可以用 `wefton batch --file ops.jsonl` 讀取相同內容。JSON 行可指定預期的結束碼，例如 `{"cmd":["version"],"expect":{"exit":0}}`。遇到非預期的結束碼就停止。若要繼續執行其他獨立指令，請加 `--best-effort`。預設會列出各行結果及最後一行的完整回覆。加 `--json` 可取得所有回覆，每行最多 256 KiB。

中斷後用相同的批次請求編號、輸入、執行環境和模式重試。已完成的指令只會回傳狀態、編號與引用的欄位。建立任務、建立席位或交付任務時若有個別請求編號，可以重試未完成的指令。其他結果不明的操作會擱置，請先確認。新工作要用新的批次編號。

若指令回傳非預期的結束碼，預設模式重播時會再次停在已記錄的失敗行。更改內容或模式需要新的批次 `--request-id`。先確認失敗的指令已完成哪些操作，再送出剩餘工作。將對已完成行的引用換成當時回傳的值，並按新清單的行號調整其餘引用。

## Linux 工作者與網頁表單

沿用上次快照的元素編號。熟悉頁面時也可以用 `open <url>` 開頭。只回傳最後的快照。

```sh
printf '%s\n' \
  "act e1 fill 'Mia Kent'" \
  'act e2 select West' \
  'act e3 click' | wefton browser batch -
```

元素變更或消失時就停止，並顯示目前頁面。請先確認已送出的內容再繼續。瀏覽器不會自動重試。
