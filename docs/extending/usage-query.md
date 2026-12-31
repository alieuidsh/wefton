# Change a scoped usage query / 修改隔離用量查詢

1. Follow the live call in `crates/usage/src/pacing_compose/quota/live.rs`
   to `collect_binding_for_turn` in `crates/usage/src/read_query.rs`.
   The public `collect_binding_with_timeout` reaches it without a turn.
   Both use `run_scoped_query_for_turn`. Change shared launch behavior there.
   從即時查詢追到 `collect_binding_for_turn`。沒有回合時也會走這條路徑。
   請在共用的 `run_scoped_query_for_turn` 修改啟動行為。
2. Keep the project, runtime, source and launch identity checks, authorization,
   turn restrictions and sign-in requirements. Pass the caller's remaining
   timeout and resolved reference to `launch_usage_source_with_timeout` in
   `crates/isolation/src/usage_source.rs`. The default is 45 seconds.
   保留身分、授權、回合與登入條件檢查。將呼叫端剩餘時間及已解析的參照交給隔離層。
   預設時限為 45 秒。
3. For a [new reply format](usage-reader.md), distinguish whole-account
   answers between turns from ordinary parsed windows. Keep the existing
   ticket ordering and `record_failed_attempt` path. Never copy raw output
   into an error.
   區分回合間的完整帳戶答覆與一般配額窗口，保留請求序號順序及失敗紀錄流程。
   錯誤訊息不得包含原始輸出。

Use the fake command in `crates/usage/tests/it/support/usage_reading_day.rs`.
Run `a_good_reading_still_counts_after_a_failed_try`,
`a_reader_that_hangs_is_a_recorded_failure_with_time_and_cause` and
`a_missing_reader_is_a_recorded_failure`. Check binding, time, cause and
unchanged last success. Also run
`scoped_usage_query_refuses_missing_launcher_without_losing_evidence` in
`crates/usage/tests/it/acceptance.rs` and
`real_iso_sandbox_limits_usage_query_runs_in_a_scoped_sandbox` in
`crates/wefton/tests/it/sandbox_limits_scoped_tools.rs`.

使用上述模擬指令及測試，驗證逾時、缺少讀取程式或啟動器時，來源綁定、失敗時間與原因
正確，且保留上次成功的資料。最後以隔離測試確認實際執行範圍。
