# Windows capability collection / Windows 能力偵測

The generic collector and gate in `crates/isolation-backends/src/win_probe.rs`
are unfinished. Adding a `WindowsCapability` variant there cannot establish
support on a host. The launch probe has separate code in
`crates/isolation-backends/src/win_probe_launch.rs`.

通用偵測與判定流程尚未完成。新增列舉值無法證明主機支援該功能。
啟動時的偵測另由上述檔案實作。
