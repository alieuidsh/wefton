# 參與貢獻

感謝你協助改善 wefton。動手之前可以先開 issue 討論。請勿公開金鑰、登入資料或私人程式碼。

## 建置與檢查

請安裝 `rust-toolchain.toml` 指定的 Rust 工具鏈，以及[發行檢查清單](docs/release-checklist.md)列出的系統相依套件。執行 `cargo build -p wefton` 建置；製作發行套件請參考[建置說明](README.zh-TW.md)。

開啟 pull request 前，請執行 `cargo xtask check --frozen` 和 `python3 -m unittest discover -s tools/release/tests`。CI 檢查（包括授權與來源檢查）都必須通過。修復錯誤時，請新增測試，先確認修復前會失敗，再確認修復後會通過。請在 pull request 說明變更與測試方法。

貢獻採用 [Apache-2.0](LICENSE) 授權：送出貢獻即表示同意以與專案相同的授權提供（inbound = outbound）。

安全問題請依 [SECURITY.md](SECURITY.md) 私下回報，不要開公開 issue。
