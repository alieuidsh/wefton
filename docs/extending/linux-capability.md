# Check a Linux prerequisite / 檢查 Linux 前置條件

1. In `crates/isolation-backends/src/linux_probe.rs`, follow
   `LinuxProbeItem::NamespaceCreation` from `gather_prerequisites` through
   `probe_with` and compare its evidence with `map_to_i01`. The single-item
   `probe_item` also calls `probe_with`. Preserve the caller's deadline.
   從命名空間檢查追到共用偵測函式，確認結果如何對應。單項偵測也使用該函式，
   須保留呼叫端的期限。
2. When changing a control, check both `l_ns_all_native_supported` and
   `l_ns_denied_namespace_unsupported_with_remedy` in
   `crates/isolation-backends/tests/it/u_c5_isolation_backends_a_linux_probe.rs`.
   Check missing evidence with `l_absent_required_evidence_not_supported`.
   修改控制條件時，分別驗證完整支援、拒絕建立命名空間及缺少必要證據的結果。
