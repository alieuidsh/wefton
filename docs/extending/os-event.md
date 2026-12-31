# Startup and OS events / 啟動與作業系統事件

Linux can resume the runner at login. After successful confirmed setup,
`crates/wefton/src/app_entry/n01_setup.rs` checks the data directory and
`runner.start_at_login` before calling `install_resume_unit` in
`crates/process/src/runner_unit.rs`. Setup reports the installed unit or a
warning if installation fails. Inspect `wefton setup --help` without changing
login settings.

Linux 可在登入時恢復執行器。確認設定並成功完成後，程式會檢查資料目錄與
`runner.start_at_login`，再安裝使用者的登入恢復單元。設定程式會顯示已安裝的單元或
安裝失敗警告。用 `wefton setup --help` 可查看選項而不變更登入設定。

The generic registration writer in `crates/host-state/src/registration.rs`
refuses changes. There is no working native event subscription or delay
inhibitor in `crates/process/src/lifecycle_events.rs`. Its
`lifecycle_event_kind` maps supplied notices only. To check the distinction,
run `all_notice_mappings` and `events_skip_noncommitting_notices_and_preserve_fields`
in `crates/process/tests/it/ea_events.rs`. A cancelled end-session notice
must produce no event. `fx_b1a_01_registration_error_keeps_choice_saved` in
`crates/setup/tests/it/u_c4_setup_a_startup_choice.rs` checks that a saved
choice can survive a failed registration.

通用登錄寫入器會拒絕變更。目前沒有原生事件訂閱或延遲關機功能。
`lifecycle_event_kind` 只轉換收到的通知。上述測試分別驗證通知對應、取消結束工作階段
時不產生事件，以及登錄失敗時仍保留已儲存的選項。
