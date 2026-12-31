# Test a runtime capability / 測試執行環境能力

In `crates/agents/src/runtime_caps.rs`, follow `probe_order` and `probe`
for one `ProbeMode`. A `ModeProbe` adapter receives a 60-second budget per
mode. The adapter must honor it. The matrix caps the report lifetime and
can mark later modes unverified after a protocol or onboarding failure.
A successful resume probe establishes no other mode.

從上述探測順序與函式追蹤單一模式。介面卡須遵守每個模式 60 秒的時限。
矩陣限制報告效期，通訊協定或初始設定失敗後，後續模式可能標示為未驗證。
恢復成功僅代表該模式。

For a probe change, use the scripted adapter in
`crates/agents/tests/it/u_c4_agents_d_runtime_caps.rs`. Run
`t05_runtime_caps_resume`, `t05_runtime_caps_timeout`,
`t05_runtime_caps_probe_order` and `t05_runtime_caps_version_invalidation`.
Keep evidence tied to the tested version and context.

變更探測時使用上述模擬介面卡，檢查恢復、逾時、順序及版本變更後的失效處理。
證據須對應受測版本與執行環境。
