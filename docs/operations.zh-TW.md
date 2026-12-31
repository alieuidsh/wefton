# 手動替換 Linux 程式

[English](operations.md)

1. 用 `wefton runner stop --project <id>` 停止目前專案的 runner，再[製作備份](data-folder.zh-TW.md#備份)。
2. 依[安裝步驟](../README.zh-TW.md#安裝)取得新版本。如果原本執行 `install.sh` 時有傳入 `--prefix <path>`，這次也請使用同一個安裝路徑。
3. 執行 `wefton version` 確認終端機啟動的版本，再執行 `wefton doctor`。

使用中的工作階段若回報 `wefton_upgraded_restart_required`，請重新啟動該工作階段。
