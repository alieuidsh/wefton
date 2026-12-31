# Verify version and lease stores / 驗證版本與租約儲存

1. Trace `VersionStore::commit_active` in `crates/artifacts/src/native_version.rs`.
   Check a stale expected generation with `a2b_native_switch_apply_generation_conflict`
   in `crates/artifacts/tests/it/u_c4_artifacts_b2_native_switch_b.rs`.
   追蹤啟用版本時的世代檢查，使用上述測試確認過期的預期世代會發生衝突。
2. Compare `LeaseStore::write` in `crates/artifacts/src/native_lease.rs`.
   Use `l_write_initial_fence` and `l_write_stale_fence` in
   `crates/artifacts/src/native_lease/u_c4_n01_native_lease.rs`.
   Keep the lease revision distinct from the active version generation.
   比對租約寫入流程，驗證初次寫入與過期版本。租約修訂編號和啟用版本的世代須分開處理。
