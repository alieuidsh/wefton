# Check a forecast strategy / 驗證預測策略

`forecast` in `crates/usage-rules/src/forecast.rs` looks up the latest
reading's reset semantics in `registered_strategy` in
`crates/usage-rules/src/forecast_strategy.rs`. Only fixed resets have a
strategy. Rolling and unknown resets cannot be projected.

預測程式按最新讀值的重設方式選擇策略。目前只有固定重設可預測。
滾動或未知的重設方式無法預測。

When changing `project_fixed`, preserve the series checks in `evaluate`.
Use the snapshot in `crates/usage-rules/tests/it/forecast_strategies.rs` to
compare the direct and selected results with
`s16_2_strategy_same_numbers_as_forecast`. Check
`edge_strategy_project_rolling_snapshot_is_not_projectable` as the negative case.

修改固定重設預測時，保留序列檢查。以上述快照比對直接運算和策略選擇的結果，
再確認滾動窗口不會得到預測值。
