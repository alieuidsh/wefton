# Extension guides / 擴充指南

Paths start at the repository root. Use a disposable checkout and private
test data. The guides name the tests that cover each change. For a new guide,
use the [template](TEMPLATE.md) and check the [extension map](../architecture.md#extension-points).

路徑以儲存庫根目錄為起點。請使用可丟棄的工作副本與私有測試資料。
各篇列出對應測試。新增說明時，請使用[範本](TEMPLATE.md)並核對[擴充清單](../architecture.md#extension-points)。

## Commands and content / 指令與內容

- [CLI command / 命令列指令](command.md) · [MCP tools / MCP 工具](mcp-tool.md) · [Setup / 初始設定](setup-screen.md)
- [Mod / 模組](mod.md) · [Shipped skills / 隨附技能](skill.md) · [Imported fields / 匯入欄位](skill-field.md)
- [Task records / 任務紀錄](task-record.md) · [Recovery messages / 復原訊息](recovery-reason.md) · [Guards / 防護規則](guard.md)

## Runtimes and Linux / 執行環境與 Linux

- [Registration / 登錄](runtime.md) · [Capabilities / 能力](runtime-capability.md) · [Native acquisition / 原生安裝](native-runtime.md)
- [Integrity / 完整性](integrity-format.md) · [Updates / 更新](update-policy.md) · [Versions and leases / 版本與租約](version-store.md)
- [Backend selection / 後端選擇](isolation-backend.md) · [Linux probes / Linux 偵測](linux-capability.md) · [Cargo cleanup / Cargo 清理](linux-cargo-targets.md)

## Usage / 用量

- [Scoped queries / 隔離查詢](usage-query.md) · [Reply parsing / 回覆解析](usage-reader.md) · [Health / 健康狀態](health-reason.md)
- [Status and locale / 狀態與語系](usage-locale.md) · [Forecasts / 預測](forecast-strategy.md) · [Unused capacity / 閒置容量](unused-state.md)
- [Reminders / 提醒](reminder.md) · [Pace threshold / 步調門檻](reminder-threshold.md)

## Limits and design notes / 限制與設計說明

These pages explain what is available and where integration stops.
以下說明現有行為及尚未整合的部分。

- [Project environments / 專案環境](project-env.md) · [Login and OS events / 登入與系統事件](os-event.md) · [Digests / 用量摘要](digest-field.md)
- [Windows probes / Windows 偵測](backend-capability.md) · [Nested sandboxes / 巢狀沙盒](nested-posture.md) · [Network rules / 網路規則](network-rule.md) · [Measurements / 資源觀測](measurement.md)
