# 審查：審多少、由誰審

[English](review.md)

## 一件工作怎麼進行

1. 主控寫一份工作說明。
2. 工作者在自己的 worktree 和分支裡完成工作。
3. 在 Linux 上，主機收到回報就對該 commit 執行[驗收指令](checks.zh-TW.md)。做事和審查的 AI 都會看到文字條件，這些文字不會當作指令執行。`wefton task show <task-id> --project <id> --actor <actor>` 會指出指令提到的檔案有哪些變更。審查者要確認測試是否被削弱。
4. 若需審查，審查者會在獨立副本中檢查結果。檢查失敗與審查退回共用修改次數，預設為 3 次（`review.max_rework_rounds`）。達到上限後請主控處理。
5. 通過驗收並滿足專案檢查與審查要求後，主控可以合併並結案。

每一輪都會保留審查者的 FAIL 判定。從第二輪起，若只剩後續事項，審查者應給 PASS。需要退回的問題請標記 `must`，說明影響、重現方法與結果。缺少必要資訊時，執行器可能會再詢問一次。

只有指定的審查者應給出裁決。若尚未收到裁決，請再問一次或改派審查者。從未綁定代理身分的終端機手動輸入的裁決會標示 `entrySource: host`。審查者名稱取自指令，無法據此辨認輸入者。

如果不需要修改檔案，工作者可以直接回覆，不必建立新的 commit。先寫出答案，另起一行寫 `Nothing to commit`，最後以該任務的 COMPLETE 回報行結束。只有問題或尚未完成的工作，都不能用這種方式交件。

不想合併、只要結束任務：`wefton task close <task-id> --drop --reason <text> --project <id> --actor <actor>`。捨棄會結束該任務執行中的回合（工作回合和審查回合都一樣，只結束回合自己的程序）；排隊中或暫停中的回合不會啟動。未完成的工作留在席位資料夾，訊息會列出停止的工作和資料夾位置。已併入 main 的工作會被拒絕、不會取消：拒絕訊息會指名批次，以及把它完成關閉的 `task close` 指令。內容有更動的審查副本（多人審查的每一部分也一樣）會保留並指名路徑；未更動的隨捨棄刪除。

預設審查者最多可以修補三個既有文字檔案，新增與刪除合計最多 60 行。任務的 mod 可以用 `review.repair_files` 與 `review.repair_lines` 設定上限；可辨識的測試檔案不計入行數。主機會發布修補、重新執行必要檢查，再快轉原工作者的工作樹。若 mod 要求確認（預設如此），主機會在同一個對話中詢問；工作者回覆 `CONFIRM` 後，任務即可依一般 PASS 流程處理。若 `review.confirm_repair` 為 false，修補通過必要檢查後就不會詢問確認。若需修正，工作者必須建立新的 commit 並回報理由。原審查者只審查與已發布修補的差異，抽查任務也適用。原審查者無法接手時，依一般規則選擇其他審查者，並通知主控由誰接手。第二次審查修補、工作者無法回覆或確認逾時時，改由專案主控決定。主控可確認，也可用 `wefton task return <task-id> --project <id> --actor <actor> --reason "退回原因"` 退回派工員重新派工。可加上 `--to <seat>` 指定工作者。預設從修補後的 commit 開始，若要從修補前開始，請加上 `--base before-repair`。

從第一次嘗試更新工作樹起，工作者有十分鐘可以確認。若工作者無法回覆或工作樹無法安全快轉，主機會保留本機變更並向專案主控說明原因。若工作者未回覆，執行器會在期限過後的第一次巡查時將決定權交給主控。逾時回覆無法讓修補通過。

若修補已交由專案主控處理，可用 `wefton review record --task <task-id> --project <id> --actor <actor> --reviewer <reviewer> --verdict PASS --summary CONFIRM` 確認。

分區審查和整合審查都綁定指派的 commit。若必須修補才能通過，請還原審查副本，回報 `FAIL` 並附上審查意見。

## 審多少

每件任務有一個層級，從 T0（最低）到 T3（最高）；新任務沒有指定就採 T2。原有任務保留已記錄的層級。`review.mode` 決定哪些層級要審：

| `review.mode` | 要審查的 |
|---|---|
| `standard`（預設） | T0 只跑自動檢查。T1 每 5 次回報抽 1 次，修正後的回報每次都審。T2、T3 一律審查。 |
| `t3-only` | 審 T3，另有下列檔案例外 |
| `off` | 都不審 |

在 `standard` 和 `t3-only` 模式下，改到[清單上的指示檔等路徑](project-files.zh-TW.md)，就算低於 T3 也會完整審查。`off` 模式會通知主控。所有模式都會執行驗收指令。因為模式設定而沒審查就結束的工作，會在稽核紀錄（`auto_review.unreviewed`）和給你 agent 的通知裡註明「未審查」。

- 只改一個專案：`wefton settings set review.mode t3-only --project <id> --actor <actor>`
- 之後的新專案都套用：`wefton setup --review t3-only`

## 由誰審

開完工作席位後，只有沒有合適的閒置或正在建立中的審查席位時才開一個。找一家已登入、有額度、沒參與這次修改的廠商，照佇列印出的指令建立席位。符合條件時會自動開始。只有手動指派時才用 `wefton review assign --task <task-id> --project <id> --actor <actor>`，接著照提示等候。讀完審查內容，確認哪些條件沒驗。

只有一個決策決定由誰審查（`crates/review-rules/src/review_choice.rs:review_choice`）：有空的另一家廠商審查席位優先；多樣性設為 `off` 時不看廠商。只有你或主控 以 `--override-diversity` 明確指定的審查者優先於它；沒有該選項時，指名的席位只在有空的另一家廠商席位中優先挑選，也可能被取代，取代時會通知。

- 只設定了一家廠商，或另一家廠商沒有審查席位：通知會寫出該做的事。依回答及可用席位，審查會等待或使用同廠商。
- `review.diversity=prefer`：先找其他廠商，沒有時才用同廠商。每次同廠商審查都會通知並留下紀錄。
- `review.diversity=require`：一直等到有另一家廠商為止。
- `review.diversity=off`：不看廠商，任何有空的席位都可審查。
- 未回答（沒有設定，或為 `auto`）：沒有符合條件的其他廠商席位時，審查會等待回答或席位。
- 只想讓某件任務由同廠商審查：`wefton review assign <task-id> --project <id> --actor <actor> --override-diversity`。只有你或主控 可以這樣做，紀錄裡會註明。

廠商依程式和模型判斷。能使用多家模型的程式（Copilot、agy、pi、API 路由）以模型為準。廠商不明的 agent 不會被當成「另一家」；請用 `wefton agent set-model <agent> --model <model> --project <id> --actor <actor>` 指定模型。
