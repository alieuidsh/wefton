# Map a usage read failure / 用量讀取失敗原因

1. Start with a synthetic failure in `crates/usage/src/read_query.rs`.
   Trace `record_failed_attempt` to the normalized reason and stage.
   `ReadFailureReason` and `reason_code` are in
   `crates/usage-rules/src/read_parse.rs`. Keep empty data distinct from a
   timeout or a parse failure. Exclude raw output.
   以模擬失敗追蹤標準化原因與階段。區分空資料、逾時與解析失敗，排除原始輸出。
2. Follow `reason_action` in `crates/usage/src/health.rs` into
   `reason_action_impl` in `crates/usage/src/health/episodes.rs`.
   Keep the actor, action and `notice_body` consistent. For example, a
   parse failure needs reader diagnostics. Stored candidate text is separate
   from the [bilingual status display](usage-locale.md).
   確認處理者、動作與通知內容一致。例如解析失敗需要讀取程式的診斷。
   儲存的候選通知與[雙語狀態顯示](usage-locale.md)分開處理。
3. In `crates/usage/tests/it/u_c4_usage_d_health.rs`, run
   `h1_repeat_same_reason_keeps_one_episode`,
   `h2_two_bindings_same_reason_two_candidates` and
   `h1_failure_after_success_keeps_last_success_and_stage`.
   驗證相同原因只保留一次事件、不同綁定各自記錄，且失敗後保留上次成功與階段資訊。

To inspect a project, set `P` to its ID and run
`wefton usage status --project "$P" --actor human:you`. This reads status.
It does not request a retry or clear a failed attempt.

將 `P` 設為專案編號後執行上述指令可查看狀態。這不會要求重試或清除失敗紀錄。
