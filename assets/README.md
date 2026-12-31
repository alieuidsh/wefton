# Repository assets / 專案資源

| Files / 檔案 | Use / 用途 |
| --- | --- |
| `assets/locales/recovery.json` | [Recovery messages](../docs/extending/recovery-reason.md) in English and zh-TW · 雙語復原訊息 |
| `assets/runtimes/registry.json`, `assets/runtimes/runtime_records.json` | [Runtime metadata](../docs/extending/runtime.md) · 執行環境資料 |
| `assets/setup/screens.json` | Initial [setup catalog](../docs/extending/setup-screen.md), supplemented by Rust code · 設定目錄初始資料，由程式補充 |
| `assets/skills/wefton/SKILL.md` | Base of the [setup bundle](../docs/extending/skill.md) · 隨附技能入口 |
| `assets/skills/catalog.json`, `assets/skills/trigger-prompts.jsonl` | Leader tiers, role index and five positive plus five negative examples per skill, checked by tests · 負責人技能層級、角色索引及每項各五筆正反測試範例 |
| `assets/skills/new-skill/skill.md`, `assets/skills/distribution.json` | Format fixture and empty metadata. Neither installs a skill · 格式測試範本與空白資料，皆不負責安裝 |
| `assets/skills/vendor_fields.json` | [Preserved extension fields](../docs/extending/skill-field.md) · 匯入時保留的擴充欄位 |
| `assets/usage/source_families.json` | [Quota source descriptions](../docs/extending/usage-reader.md) · 配額來源資料 |

Setup embeds the leader payloads listed in
`crates/setup/src/setup_skills/embedded_tiers.rs`. Changing a catalog or a
template alone leaves the installed bundle unchanged.

設定程式使用上述 Rust 清單內嵌負責人技能。只修改目錄或範本不會改變安裝內容。
