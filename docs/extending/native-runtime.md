# Native acquisition / 原生執行環境取得流程

Inspect `wefton setup fetch --help` for the installed interface. The
installation path in `crates/wefton/src/app_entry/runtime_install.rs` checks
runtime eligibility and release evidence. A local registry edit cannot
authorize a new download.

使用上述說明查看已安裝的介面。安裝流程會檢查執行環境資格與發行證據。
修改本機登錄表無法授權新的下載。

For an offline adapter test, trace `AcquisitionAdapter` and `adapter_for`
in `crates/artifacts/src/native_release.rs`. The caller supplies the
adapter list. In `crates/artifacts/tests/it/u_c4_artifacts_b2_native_release.rs`
run `a2a_native_release_registry_selects_runtime` and
`a2a_native_release_adapter_missing_unconfirmed`. Use the fixture's local
inputs. An unknown ID must stay unconfirmed.

離線測試時，追蹤呼叫端提供的介面卡清單並使用本機測試資料。
以上述案例驗證可選擇已知執行環境，未知編號仍為未確認。
