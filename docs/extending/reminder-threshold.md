# Check the pace threshold / 檢查步調門檻

Follow `pace_status` in `crates/usage-rules/src/pace_line.rs`.
For a positive allowance the burn rate must **exceed** 1.5 times that
allowance to count as over pace. With an allowance of 10, 15 is on pace
and 15.1 is over. With a zero allowance any positive burn is over.

查看上述函式。額度為正時，消耗速率必須**超過**額度的 1.5 倍才算過快。
例如額度為 10 時，15 仍正常，15.1 則過快。額度為零時，只要消耗速率為正就算過快。

When changing the factor, update `pace_factor_boundaries` in
`crates/usage-rules/tests/it/acceptance_pace_line.rs` and check
`pace_should_warn_only_on_entry_to_over_pace`. Verify the
[reminder](reminder.md) still uses this result. Adding a number to a
threshold list alone has no effect on this comparison.

調整倍數時，請同步更新邊界測試，並檢查只有剛進入過快狀態時才警告。
確認[提醒](reminder.md)仍使用該結果。只在門檻清單新增數字不會改變判斷。
