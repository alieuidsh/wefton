# Check a guard decision / 檢查防護規則判定

A denial in an approval decision and the result of writing an owned entry
are separate. Registering a guard in a test registry does not install a
global file-write veto.

核准決策中的拒絕與寫入受管項目的結果分開處理。在測試登錄表加入防護規則，
不會啟用全域檔案寫入禁令。

1. Compare `evaluate_final_deny` and `evaluate_file_write_guard` in
   `crates/policy-rules/src/final_deny.rs`. Check the refusal latch with
   `w226a_latch_survives_later_allow` in `crates/policy-rules/tests/it/acceptance.rs`.
   比對兩種判定，驗證後續允許不會解除已記錄的拒絕。
2. Follow `recheck_refusal` and `guarded_write` in
   `crates/service/src/guarded_write.rs`. In
   `crates/service/tests/it/u_guarded_write.rs`, run
   `w226a_recheck_runs_every_guard_in_order` and
   `w226d_keep_denied_write_written_and_audited_l13`. The latter fixture
   retains the write and records the audit event.
   追蹤重新檢查與寫入的處理。上述測試驗證檢查順序，以及保留寫入並記錄稽核事件的案例。
