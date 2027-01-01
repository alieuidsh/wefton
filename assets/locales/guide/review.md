# 審查與退回

手動指派審查前要有空的審查席位。勿直接派工給審查者。結案前請記下成果摘要、產出和檢查結果。沙盒裡的工作者請照回合指示，用最後一行交件。

一項通過時照指示推進。多項通過時，從收件匣複製含完整 JSON 的合併檢查命令，依序規劃並執行。檢查失敗時退回指定任務，先推進重新檢查通過的批次，讓原作者從新主分支開始。等待再次審查通過後推進修正。

指派後依提示等待判定。只對已回報的工作指派審查或退回。一般退回請說明原因，僅修補待確認時才用 `--to` 指定對象。只驗證與合併有 commit 的工作。純回答沒有 commit 時，須已儲存回覆且工作樹乾淨，才能用 `--answered` 結案。以 `--waive-review` 豁免後若仍是 REPORTED，先依提示合併再關閉。新版本須重新審查或豁免。
- 以 `TASK_REPORT task-7: COMPLETE <一句話>` 作結 — 結案前僅受派者的最終行可回報。只回報已確認的工作。
- `wefton review assign --task task-7 --project demo --actor agent:agent_lead` — 申請人工指派審查。
- `wefton review verdict pass --reason "CSV round trip passed"` — 限受派審查者查證後使用。勿代判。
- `wefton task return task-7 --project demo --actor agent:agent_lead --reason "Quote embedded commas"` — 指出具體缺陷後退回。已驗收者略過。
- `wefton review verify --task task-7 --project demo --actor agent:agent_lead` — 驗證簽署的 PASS。未判定前略過。
- `wefton review promote --task task-7 --project demo --actor agent:agent_lead --expect-main 0123456789abcdef0123456789abcdef01234567` — 使用剛查核的主線編號。主線已移動就停止。
- `wefton task close task-7 --answered --project demo --actor agent:agent_lead` — 關閉已交付的回答。合併程式碼後請省略已答覆選項。

其他 `wefton guide` 主題 — [追查審查決定](ledger.md), [必要檢查失敗](checks.md).
