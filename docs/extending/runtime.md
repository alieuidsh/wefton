# Runtime registration / 執行環境登錄

For an installed Linux build, inspect `wefton runtime community list` and
`wefton runtime community add --help`. See [community runtimes](../community-runtime.md)
for the supported manifest and admission path.

在已安裝的 Linux 版本上，使用上述指令查看社群執行環境清單及新增選項。
支援的清單格式與准入流程請參閱[社群執行環境](../community-runtime.zh-TW.md)。

For a built-in runtime, compare `assets/runtimes/registry.json` with
`embedded_registry_covers_six_first_release_runtimes` in
`crates/plugin-rules/tests/it/u_c_registry_reader.rs`. Registry recognition
alone provides no executable, [installation](native-runtime.md),
[launch support](isolation-backend.md) or [mode evidence](runtime-capability.md).

內建執行環境的登錄資料可用上述測試核對。只有登錄資料不會提供執行檔、
[安裝](native-runtime.md)、[啟動支援](isolation-backend.md)或[模式證據](runtime-capability.md)。

## ACP session mode and timeouts / ACP 工作階段模式與時限

See `crates/contracts/src/acp_manifest_facts.rs` for the profile selection. The Linux host uses the profile's `linux_mode` override when present. Community sessions on Linux use ACP. The generic ACP factory requires Linux and the `acp` run mode. Other platforms use the native profile mode.

Explicit project `limits.timeouts` settings apply to Linux generic ACP turns even when the dispatch ledger is disabled. The first-event, idle and tool deadlines cannot exceed the total deadline, which is also bounded by the remaining budget and role limit. Without an explicit `timeouts` block, this ACP override is inactive. Windows and native non-ACP turns still require the dispatch ledger for these policy timeouts. This setting does not change login or admission probe deadlines.

See [community sign-in](../community-runtime.md) or [社群執行環境登入](../community-runtime.zh-TW.md) for the guest login directory and import rules.

Linux 優先採用設定檔中的 `linux_mode`。Linux 上的社群工作階段使用 ACP，
通用 ACP 工廠需要 Linux 與 `acp` 模式，其他平台使用設定檔的原生模式。

在 Linux 通用 ACP 回合中，即使未開啟派送紀錄，專案明確設定的 `limits.timeouts` 仍生效。
首個事件、閒置與工具時限不得超過總時限，總時限也受到剩餘預算和角色上限約束。
沒有明確設定時不套用此覆寫。Windows 及非 ACP 原生回合仍須開啟派送紀錄才會採用這些時限。
這項設定不會變更登入或准入測試的時限。訪客登入目錄與匯入規則請參閱上方連結。
