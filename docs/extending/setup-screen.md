# Check a setup question / 檢查設定問題

1. Start with `wefton setup --help`. For wizard questions, trace
   `SetupScreen` in `crates/feature-ports/src/setup.rs` through
   `canonical_screen` and `evaluate_setup` in `crates/setup-rules/src/engine.rs`.
   The engine maps `Defaults` to `Setting` and `Welcome` to `Agents`.
   先查看設定說明，再從畫面列舉追蹤到流程判定。上述兩組名稱會對應到同一畫面。
2. For a wording change, update the matching English and zh-TW entries in
   `embedded_catalog` in `crates/setup-rules/src/i18n.rs`.
   `assets/setup/screens.json` starts empty. It cannot add a wizard step
   by itself.
   變更文字時，同步更新內嵌目錄中的英文與繁體中文。初始資料檔為空，不能單獨新增步驟。
3. Run `m8_parity_false_when_zh_tw_lacks_a_key` in
   `crates/setup-rules/tests/it/acceptance_i18n.rs` and
   `f1_confirm_absent_returns_confirmation_required` in
   `crates/setup-rules/tests/it/acceptance.rs`.
   驗證缺少翻譯時可偵測到差異，且尚未確認時仍要求確認。
