# Parse a quota reply / 解析配額回覆

1. Pick an existing source in `assets/usage/source_families.json`. For
   example, compare the Muse field path and window names with
   `fx_pct_good_parse_read_parse` in
   `crates/usage-rules/tests/it/acceptance_read_parse.rs`.
   先選用現有來源，例如比對 Muse 的欄位路徑、窗口名稱與上述成功範例。
2. Trace `parse_source_output` in `crates/usage-rules/src/read_parse.rs`
   to `parse_meters` in `crates/usage-rules/src/source_extension.rs`.
   Change the fixture and parser together for a new meter shape. Keep the
   distinction between an empty answer and invalid JSON. Check
   `fx_pct_empty_stdout_no_data_read_parse` and
   `fx_pct_unparsable_parse_failure_read_parse`.
   變更計量格式時同步修改測試資料與解析程式。用上述測試區分空白回覆與無效 JSON。
3. For sources queried between turns, check `read_answer` in
   `crates/usage-rules/src/answers.rs` and follow the
   [binding query](usage-query.md). A parser alone cannot authorize a launch.
   回合間查詢的來源另走完整答覆流程。請依[綁定查詢](usage-query.md)驗證，
   解析程式本身無法授權啟動。
