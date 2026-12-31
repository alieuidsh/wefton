# Classify unused capacity / 閒置容量分類

This is a rule-level change. The installed program has no unused-state
label registry or digest delivery path. An annotation alone sends no reminder.

這是規則層的變更。目前沒有閒置狀態標籤登錄表或摘要傳送流程。單靠註記不會發送提醒。

1. Check `UnusedState` in `crates/contracts/src/usage_outcome_records.rs`.
   In `crates/usage-rules/src/unused.rs`, compare `classify_unused` with
   `unused_candidacy`. The former classifies the snapshot. The latter checks
   eligibility for a reminder, including freshness, spare quota and reset.
   檢查狀態定義，分別確認快照分類與提醒資格。後者還要檢查資料時效、剩餘配額及重設時間。
2. In `crates/usage-rules/tests/it/acceptance_pacing_slow.rs`, compare
   `s16_5_unused_classify_7h59m_not_unused` with
   `s16_5_unused_classify_exactly_8h`. Check
   `s16_5_unused_classify_running_turn_blocks` as well. A running turn
   blocks the unused classification even after eight hours.
   比較閒置七小時五十九分與剛滿八小時的判定。若有回合正在執行，即使已滿八小時也不算閒置。
3. In `crates/usage-rules/tests/it/acceptance_pacing_slow_edges.rs`, run
   `edge_unused_valid`, `classify_unused_failed_young_cache` and
   `unused_candidacy_false_rolling_reset` to check a valid candidate and
   the exclusions for a failed read and a rolling reset.
   驗證有效的候選通知，並確認最近一次讀取失敗及滾動重設的排除條件。
