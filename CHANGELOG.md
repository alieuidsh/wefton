# Changelog

This file records the 0.1.0 release in English and Traditional Chinese.
It follows the Keep a Changelog layout.

## EN

## [0.1.0] - 2026-12-31

### Added

- Review is on by default. A different vendor reviews when available; otherwise a model from the same vendor can review.
- Tier routing follows the review mode: T0 tasks get automatic checks only, T1 tasks are sampled, and T2 and T3 tasks are always reviewed; work completed without a review is marked unreviewed in the audit record and in the delivery note.
- Sandboxed runs per role using bubblewrap on Linux.
- Quota holds: new turns can be held when an eligible usage reading shows an exhausted window.
- Audit records track task actions.
- One Rust binary: a single wefton executable, which itself needs no Node.js or Python.
- Supported runtime ids in this build: `openai.codex`, `meta.muse`, `github.copilot`, `xai.grok`, `google.agy`, `pi.pi`.

### Platform and command support

- Claude models are available through the pi API runtime.
- On Windows, use wefton inside WSL2 (`docs/windows.md`).
- Use `wefton usage status` for the latest readings and `wefton usage report` for recorded turns and token counts; `check`, `tokens`, `limits`, `calibrate`, `pool-sources` and `budget` are not `usage` words in this build. The [private desktop (beta)](docs/desktop.md) is available through `wefton desktop` only inside an agent's sandbox. What is still experimental is listed in `docs/experimental.md`.

## zh-TW（正體中文）

## [0.1.0] - 2026-12-31

### 新增

- 審查預設開啟：有其他廠商可用時由不同廠商審查，否則可由同廠商的模型審查。
- 依層級分流並遵循審查模式：T0 僅自動檢查，T1 抽樣審查，T2 與 T3 必審；因模式而未經審查即完成的工作，會在稽核紀錄與交付訊息中標示為未審查。
- 依角色隔離執行：Linux 使用 bubblewrap。
- 額度暫停：當符合條件的用量讀數顯示額度已用完，可以暫停新的回合。
- 稽核紀錄追蹤任務動作。
- 單一 Rust 執行檔：只有一個 wefton 執行檔，wefton 本身不需要 Node.js 或 Python。
- 此版本支援的 runtime id：`openai.codex`、`meta.muse`、`github.copilot`、`xai.grok`、`google.agy`、`pi.pi`。

### 平台與指令支援

- 透過 pi 的 API 模式使用 Claude 模型。
- 在 Windows 上請於 WSL2 裡使用（`docs/windows.zh-TW.md`）。
- `wefton usage status` 顯示最新讀值，`wefton usage report` 顯示已記錄的回合與詞元數；`check`、`tokens`、`limits`、`calibrate`、`pool-sources` 和 `budget` 在此版本不是 `usage` 的子命令。只能在 agent 的沙盒裡用 `wefton desktop` 操作[私人桌面（測試版）](docs/desktop.zh-TW.md)。還在實驗中的功能列在 `docs/experimental.zh-TW.md`。
