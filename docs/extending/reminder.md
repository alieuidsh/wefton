# Change a usage pace reminder / 修改用量步調提醒

1. In `crates/usage/src/pacing_compose/reminders.rs`, follow
   `evaluate_pacing` from `window_line` to `PaceStatus::OverPace`. Inspect
   the [threshold](reminder-threshold.md) separately from the message.
   在評估函式中從窗口計算追到超出步調的判斷。[門檻](reminder-threshold.md)與訊息文字分開處理。
2. Edit both languages together in `pace_body_text`. Keep
   `usage_pace_over_allowance`, the pool, window and UTC reset, and render
   missing percentages as “not known” / “不知道”. `render_pace_body` uses
   the latest reading. Preserve the candidate key on retry.
   同步修改兩種語言。保留原因代碼、配額池、窗口與 UTC 重設時間，未知百分比顯示「不知道」。
   顯示函式使用最近一次讀值，重試時應保留候選通知的識別鍵。
3. Check the limits in `crates/usage/src/pacing_compose.rs` (1,024 quota
   rows, 64 rendered candidates, 4,096 bytes per body). Run
   `pace_key_covers_pool_window_reset_and_crossing` in
   `crates/usage-rules/tests/it/acceptance_pace_line.rs`.
   確認上限為 1,024 筆配額資料、64 筆候選通知與每則 4,096 位元組，並測試識別鍵。

The `reminder_kinds` list alone cannot enable another predicate, composite
delivery or deadline escalation. Those require separate implementation.

只改 `reminder_kinds` 清單無法啟用其他條件、合併傳送或到期升級，這些功能需另行實作。
