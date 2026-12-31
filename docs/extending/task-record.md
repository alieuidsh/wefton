# Check a task record change / 檢查任務紀錄變更

Start at `TaskRecord` in `crates/messages/src/task_lifecycle.rs`.
`DispatchIntent` and `StagedReply` in
`crates/messages/src/tasks_messages/recovery_journal.rs` describe work
in progress. They do not define the task schema. Keep task identity and
revision checks intact when changing fields.

請從任務紀錄本身著手。派送意圖與暫存回覆描述進行中的工作，並不定義任務結構。
變更欄位時須保留任務身分與修訂編號檢查。

Trace `settle_reply` in `crates/messages/src/tasks_messages/recovery_settlement.rs`.
In `crates/messages/tests/it/u_pm1_blocker.rs` run
`failed_task_commit_leaves_staged_reply_retryable` and
`stale_dispatch_reply_is_fenced_without_retry_or_unsettled_notice`.
Check that a failed write can be retried and a stale reply cannot replace
newer work.

追蹤回覆結算流程。以上述測試確認寫入失敗後可以重試，過期的回覆不得覆蓋較新的工作。
