# Edit a recovery message / 修改復原訊息

1. For a refusal, trace `recovery_line` in
   `crates/sessions/src/sessions/recovery_provider.rs` to
   `assets/locales/recovery.json`. Compare `recovery_effect_uncertain` in
   both languages. Both must explain that an external action may already
   have taken effect and will not be repeated.
   拒絕訊息從上述目錄讀取。比對兩種語言，確認都說明外部動作可能已生效，
   因此不會重複執行。
2. For a summary, check `catalog_lines` and `localized_summary` in the same
   Rust file. Keep the summary ID and redaction. Run
   `edge_localized_distinct_languages`, `edge_localized_held_id_redacted`
   and `f3_unknown_effect_blocks_fallback` in
   `crates/sessions/tests/it/u_c4_sessions_c_recovery_provider.rs`.
   摘要範本另在同一 Rust 檔案中。保留摘要編號與遮蔽處理。
   驗證語言差異、敏感資料遮蔽及效果未知時不會改走備援流程。
