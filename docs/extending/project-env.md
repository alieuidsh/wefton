# Project environments / 專案環境

This release has no project environment builder, adapter registry or
build/status command. A project limit cannot turn one on. Check the installed
project commands with `wefton project --help`.

此版本沒有專案環境建置器、介面卡登錄表或建置與狀態指令。專案限制無法啟用這些功能。
請用 `wefton project --help` 查看已安裝版本的專案指令。

For the vendor CLI itself see [runtime installation](native-runtime.md).
For reuse of Rust build output see [Linux Cargo targets](linux-cargo-targets.md).
Neither mechanism provisions packages for a project.

如需安裝廠商的 CLI，請參閱[執行環境安裝](native-runtime.md)。
如需重用 Rust 建置結果，請參閱 [Linux Cargo 快取](linux-cargo-targets.md)。
兩者都不會為專案安裝套件。
