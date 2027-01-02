# Changelog

This file records releases in English and Traditional Chinese.
It follows the Keep a Changelog layout.

## EN

## [0.1.1] - 2027-01-02

### Fixed

- Reviews and other background work could fail to start when the shell and user services used different settings folders. The background runner now uses the folders of the shell that started it. If the runner is already running, use `wefton runner stop` and start it again. If you use start at login, turn it on again to update its settings.
- The signed runtime list renews automatically again. The renewal job failed while removing passwordless sudo before any vendor program runs; it now removes it and checks that it is gone.
- Public CI checks pass again. A release draft now requires a successful CI run for the exact commit being released.
- The release export runs the public CI checks first and shuts down every process it starts, even if a check fails or times out.
- Checks no longer fail on source files with secret-shaped names. A tracked file such as `src/credentials.rs` is now part of every check run; files the red list hides stand by name with hidden content, as in the worker's place, and the run names them with the remedy instead of failing the work.
- After an interrupted work-copy creation, wefton can set a recognizable half-made Git registration aside without deleting it. If Git reports another incomplete registration, wefton names it and suggests a command to move it when no wefton runs.
- Starting agents together no longer holds the machine-wide authorization lock throughout session creation, reducing timeouts from contention. Other admission checks still apply.
- A session started with fresh context gets a new work copy; the previous copy is kept in place and its location is reported.
- `wefton project checks set` accepts suggested commands such as `cargo test --offline --locked`. A missing tool can be reported with the locations checked.
- Verdicts from a review split into parts are joined into one result. A failed verdict or conflicting repairs still need attention before merging.
- `wefton agent spawn` and `wefton agent ask` refuse blank values for choices such as runtime and request ID instead of treating them as omitted. A blank `--request-id` is refused.
- Worker instructions now say to commit ordered work step by step and report a partial result; they describe when to ask about work that is too big.

### Security

- Updated `serde_json` to 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650, RUSTSEC-2026-0659), `zbus` to 5.19.3 (RUSTSEC-2026-0724, RUSTSEC-2026-0740, RUSTSEC-2026-0752) and `zvariant` to 5.15.2 (RUSTSEC-2026-0741).
- CI now checks both dependency lockfiles for known security advisories.

### Known problems

- After `wefton session stop` or `wefton runner stop`, an agent can remain busy after its process has ended, and `session release` can refuse it while recovery cannot confirm the process tree. Its files are kept. Let running turns end before stopping the runner when possible.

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

## [0.1.1] - 2027-01-02

### 修正

- 當 shell 與使用者服務使用不同的設定資料夾時，審查和其他背景工作可能無法啟動。背景執行器現在會沿用啟動它的 shell 所用的資料夾。若執行器已在執行，請先執行 `wefton runner stop` 再重新啟動。若使用登入時自動啟動的功能，請重新開啟這項功能以更新設定。
- 已簽署的執行環境清單恢復自動續期。續期作業原本在執行任何廠商程式前移除免密碼 sudo 時失敗；現在會確實移除，並檢查已經移除。
- 公開的 CI 檢查已恢復正常。建立發行草稿前，預定發行的同一筆提交必須通過 CI 檢查。
- 匯出發行版本前會先執行公開的 CI 檢查。即使檢查失敗或逾時，匯出工具也會結束它啟動的所有程序。
- 名稱像機密的原始碼檔案不再讓檢查失敗。已追蹤的檔案（例如 `src/credentials.rs`）現在都會進入每一次檢查；紅名單隱藏的檔案會具名留位但隱藏內容，與工作區所見相同，而且執行結果會列出它們的名稱與處理方式，不會算成工作的失敗。
- 建立工作副本的過程中斷後，wefton 可以將符合可辨識條件的未完成 Git 登記移到一旁，不會刪除。若 Git 回報其他不完整的登記，wefton 會指出名稱，並建議在沒有 wefton 執行時移走的指令。
- 同時啟動代理時，建立工作階段的整個過程不再佔住全機共用的授權鎖，減少因競爭造成的逾時；其他啟動檢查仍會執行。
- 以全新上下文啟動工作階段時，會取得新的工作副本；先前的副本保留在原處，並會告知其位置。
- `wefton project checks set` 會接受建議的指令，例如 `cargo test --offline --locked`。缺少工具時，可能會指出找過的位置。
- 分成多個部分的審查結論會彙整成一份結果。若結論為失敗或修補互相衝突，合併前仍須處理。
- `wefton agent spawn` 與 `wefton agent ask` 對執行環境、請求 ID 等選項的空白值會拒絕，不再視為未指定；空白的 `--request-id` 會被拒絕。
- 工作者的指示現在要求將有順序的工作逐步提交，並回報部分完成的結果；指示也說明何時應詢問工作是否太大。

### 安全性

- 將 `serde_json` 更新至 1.0.157（RUSTSEC-2026-0649、RUSTSEC-2026-0650、RUSTSEC-2026-0659）、`zbus` 更新至 5.19.3（RUSTSEC-2026-0724、RUSTSEC-2026-0740、RUSTSEC-2026-0752）、`zvariant` 更新至 5.15.2（RUSTSEC-2026-0741）。
- CI 現在會比對已知的安全公告，檢查兩份鎖定檔中的相依套件。

### 已知問題

- 執行 `wefton session stop` 或 `wefton runner stop` 之後，代理可能在程序結束後仍顯示忙碌；若復原程序無法確認程序樹，`session release` 可能會拒絕。檔案會保留。情況允許時，請先讓進行中的回合結束再停止執行器。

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
