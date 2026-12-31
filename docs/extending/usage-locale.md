# Format usage status / 用量狀態格式

1. Start in `crates/wefton/src/app_entry/usage_status.rs`. The Linux and
   Windows status handlers use `digest_rows_text` in
   `crates/usage-rules/src/present/status.rs` for text. Edit both halves of
   the same line, for example “no configured pools” and “沒有已設定的配額池”.
   Linux 與 Windows 共用上述文字格式函式。請同步修改同一行的英文和繁體中文。
2. Preserve the reason code, escaped source labels, unknown values and
   `format_usage_instant` in `crates/usage-rules/src/present.rs`. JSON keeps
   its keys and UTC instants. Use UTC or a numeric offset for the display test.
   保留原因代碼、已跳脫的來源標籤、未知值及時間格式函式。JSON 的鍵名與 UTC 時間不變。
   測試顯示時請指定 UTC 或數字時差。

Use `usage status` for recorded turns and input and output token counts.
On Linux, set `P` to an existing project ID. Check both languages and JSON.
The header should show the requested offset. A project without pools must
distinguish missing data from zero use.

使用 `usage status` 查看已記錄的回合與輸入、輸出 token 數。
在 Linux 上將 `P` 設為現有專案編號，檢查兩種語言和 JSON。標題應顯示指定時差。
沒有配額池時，缺少資料與用量為零必須能區分。

```sh
WEFTON_LANG=en wefton usage status --project "$P" --actor human:you --zone +05:30
WEFTON_LANG=zh-TW wefton usage status --project "$P" --actor human:you --zone +05:30
wefton usage status --project "$P" --actor human:you --zone UTC --json
```

Run `g36_unknown_line_is_distinct_from_explicit_exhaustion` and
`b338_digest_rows_text_escapes_vendor_control_chars_and_newlines` beside the
formatter. Run `int_usage_status_zones_succeed_without_store_writes` in
`crates/wefton/tests/it/int_f_usage_rules_35_acceptance.rs` for the entry point. Check
`int_usage_status_shows_codex_turns_and_token_reasons` in the same file
for recorded turns and reasons for missing token counts.

執行上述格式測試以檢查未知值及控制字元，再以指令入口測試驗證時區、儲存狀態、
回合與缺少 token 數的原因。
