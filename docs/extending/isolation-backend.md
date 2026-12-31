# Check backend selection / 檢查隔離後端選擇

`fallback_order` in `crates/isolation-backends/src/backend_registry.rs`
lists one candidate per OS. Trace `select_backend` on Linux to
`BubblewrapBackend` in `crates/isolation-backends/src/linux_bubblewrap.rs`.
The Windows arm of this selector returns an error. Editing the order alone
cannot install a backend or change the Windows launch path.

每個作業系統只列一個候選後端。在 Linux 上可從選擇函式追到 bubblewrap。
這個選擇函式的 Windows 分支會回傳錯誤。只改順序無法安裝後端或變更 Windows 啟動流程。

For a selection change, run `order_and_first_supported`,
`refusal_carries_the_single_candidate` and `probe_error_is_propagated`
beside the registry. On Linux, check `real_linux_startup_probe` in
`crates/isolation-backends/tests/it/backend_conformance.rs`. A failed
probe must never cause an unisolated launch.

變更選擇邏輯時，先驗證順序、拒絕原因及錯誤傳遞，再執行 Linux 啟動偵測測試。
偵測失敗時不得在未隔離的環境啟動。
