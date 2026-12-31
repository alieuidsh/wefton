# Trace an installed CLI command / 追蹤已安裝的指令

1. Use `wefton optimize --help` as a working example. Compare its positional
   words, flags and bilingual description with
   `crates/feature-ports/src/commands/catalog/optimize.rs`. Group registration
   lives in `crates/feature-ports/src/commands/catalog.rs`.
   以上述說明為例，比對位置參數、旗標與雙語說明，再確認指令群組登錄。
2. Follow `installed_command_handlers` in `crates/wefton/src/lib.rs` to
   `crates/wefton/src/commands/mod.rs`. Check both OS routes. The registry
   in `crates/cli/src/compose.rs` needs a handler. Editing metadata alone
   cannot implement a command.
   從已安裝的處理函式清單檢查兩個作業系統的路徑。只改說明資料無法實作指令。
3. For a new example, edit the route in `crates/cli/src/help_detail.rs`.
   Check the printed command on a disposable project and update its help
   fixture under `crates/wefton/tests/it/golden/`. Run
   `installed_optimizer_help_next_command_shows_advice` and
   `installed_cli_golden` in `crates/wefton/tests/it/golden.rs`.
   同步修改範例與雙語提示，在測試專案執行印出的指令，更新說明測試資料並執行上述測試。

For a new group, also check [MCP exposure](mcp-tool.md) and batch behavior.
新增群組時也要檢查 [MCP 工具](mcp-tool.md)及批次行為。
