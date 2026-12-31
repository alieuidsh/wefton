# Check publisher evidence / 檢查發行證據

In `crates/artifacts/src/native_verify.rs`, pass a test `IntegrityVerifier`
in the slice supplied to `integrity_evidence`. Use local bytes, the
algorithm name and an optional published digest. The caller supplies the
verifiers. This test does not add an accepted release format to setup.

在上述檔案使用本機資料、演算法名稱及選填的發行摘要，將測試用驗證器放入呼叫端
提供的清單。這項測試不會讓設定程式接受新的發行格式。

Run `integrity_wrapper_controls` and
`integrity_wrapper_rejects_mismatched_algorithm_even_when_result_is_true`
in that file. A missing digest yields `NotFound`. A mismatch must never
yield `PublishedVerified`.

執行同檔案中的上述測試。缺少摘要時應為 `NotFound`，
不符時不得回報 `PublishedVerified`。
