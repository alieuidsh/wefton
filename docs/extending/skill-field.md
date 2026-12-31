# Preserve a vendor skill field / 保留廠商技能欄位

1. Test a proposed top-level key with an in-memory `FieldRegistry` first.
   In `crates/skill-rules/src/format.rs`, `normalize` keeps registered
   extension **values** in `frontmatter.extensions`. Unregistered non-core
   names appear in `stripped_field_names`. Only register public metadata.
   先用記憶體中的登錄表測試頂層欄位。已登錄的擴充欄位會保留**值**，
   未登錄且非核心的欄位則只記錄移除的名稱。僅登錄公開資料。
2. For example, run `unknown_field_stripped_and_vendor_field_kept` in
   `crates/skill-rules/tests/it/f_f_skill_rules_5_format.rs`. To ship a
   reviewed field, add its name to `fields` in `assets/skills/vendor_fields.json`
   and update the empty-list assertion in `embedded_registry_and_template`
   to check the actual names. Keep the revision check. The embedded bytes
   determine the revision automatically.
   執行上述測試。要隨程式提供已審核的欄位，將名稱加入 `fields`，
   並把空清單斷言改為檢查實際名稱。保留版本檢查，版本由內嵌內容自動決定。
