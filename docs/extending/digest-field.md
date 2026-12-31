# Digest design only / 摘要設計範圍

Digest preview, scheduled delivery and runner or leader callbacks are
unavailable. There is no installed digest command or delivery test to extend.
`crates/usage-rules/src/digest_view.rs` defines `DigestPreview`, the
`DigestField` values and their order in `digest_fields`. Adding a field there
changes the data model alone.

目前沒有摘要預覽、排程傳送、執行器或主控回呼，也沒有可擴充的摘要指令或傳送測試。
上述檔案定義預覽結構、欄位與順序，新增欄位只會改變資料模型。

For a visible change to today's usage output, follow
[status formatting](usage-locale.md). The shared helper `escape_value`
escapes carriage returns and newlines even when no digest is produced.

要修改目前可見的用量輸出，請參閱[狀態格式](usage-locale.md)。
即使沒有產生摘要，共用函式 `escape_value` 仍會跳脫歸位與換行字元。
