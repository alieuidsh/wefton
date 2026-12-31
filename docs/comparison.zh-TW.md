# 從派工到合併，誰來決定下一步？

| 工具 | 星數 | 誰在操作 | 預設關進沙盒 | 合併前要別家審過 | 誰來合併 | 系統 | 視窗／手機 | 授權 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| **wefton** | 剛推出 | 你的主控 AI | ✓¹ | 別家優先² | wefton（本機）³ | Linux／WSL2 | —／— | [Apache-2.0](../LICENSE) |
| **Orca** | 22.6 萬 | 你或 AI | 官方沒寫 | 官方沒寫 | 官方沒寫 | Linux／macOS／Windows | ✓／✓ | MIT |
| **Paperclip** | 12.6 萬 | 你或 AI | 看設定 | 官方沒寫 | 官方沒寫 | 官方沒寫 | 網頁／✓ | MIT |
| **T3 Code** | 11.8 萬 | 你或 AI | —⁴ | 官方沒寫 | AI 合併 PR⁴ | Linux／macOS／Windows | ✓／✓ | MIT |
| **Ruflo** | 8.6 萬 | AI 團隊 | 官方沒寫 | 官方沒寫 | 官方沒寫 | Linux／macOS／Windows | 官方沒寫 | MIT |
| **Multica** | 6.2 萬 | 你 | 官方沒寫 | 官方沒寫 | 你決定 | Linux／macOS／Windows | ✓／iOS⁵ | Multica |
| **Herdr** | 5.7 萬 | 你或 AI | 官方沒寫 | 官方沒寫 | 官方沒寫 | Linux／macOS／Windows | ✓／✓ | Apache-2.0（終端機） |
| **Paseo** | 2.9 萬 | 你或 AI | 官方沒寫 | 可選別家 | 你（手動） | Linux／macOS／Windows | ✓／✓ | Apache-2.0 |
| **cmux** | 2.9 萬 | 你或 AI | 官方沒寫 | 官方沒寫 | 官方沒寫 | macOS | ✓／iOS⁶ | GPL-3.0+⁶ |
| **Vibe Kanban**（將停止營運） | 2.9 萬 | 你 | 官方沒寫 | 官方沒寫 | 你合併 PR | 官方沒寫 | 網頁／官方沒寫 | Apache-2.0 |
| **Symphony (OpenAI)** | 2.9 萬 | 服務程式 | 看設定⁷ | 官方沒寫 | 核准後由 AI⁷ | Linux／macOS⁷ | 網頁／官方沒寫 | Apache-2.0 |
| **Gas Town** | 1.9 萬 | Mayor | 官方沒寫 | 官方沒寫 | Refinery⁸ | Linux／macOS／Windows⁸ | 網頁／官方沒寫 | MIT |
| **Omnigent** | 1.2 萬 | 你或 AI | ✓ Linux／macOS⁹ | Polly 會送別家審 | 你（用 Polly 時） | Linux／macOS／Windows | ✓／✓ | Apache-2.0 |
| **一個 AI 加子代理** | 依工具 | 主代理 | ✓ Codex¹⁰ | 官方沒寫 | 官方沒寫 | Linux／macOS／Windows | 看程式¹⁰ | 看程式¹⁰ |

這 12 個專案都能執行或協調多個寫程式的 AI。依 GitHub 星數排列，2026-12-31 讀取；星數不等於使用人數，部分專案有公布數字，但統計期間和平台不同。排序採用未四捨五入的星數。

[Herdr](https://herdr.dev/blog/connecting-the-machines/) 在 9 月公布下載量超過 70 萬次。[Paseo](https://paseo.sh/blog/first-year-of-paseo) 在 12 月 29 日公布 GitHub 發行版下載約 200 萬次，手機版每月活躍使用者約 3.5 萬人。[Vibe Kanban](https://vibekanban.com/) 列出超過 3 萬名活躍使用者，未註明統計期間。

✓ 表示有，— 表示沒有，「官方沒寫」表示下方資料沒交代。Git 工作樹分開各自的修改，沙盒限制程式能存取的主機資源。 [English](comparison.md)

1. **wefton** 在 Linux 上讓每個工作者都用[沙盒](sandbox.zh-TW.md)。工作者預設能上網，[專案檢查](checks.zh-TW.md)一律離線執行。
2. **wefton** 預設把 T2、T3 任務全數[送審](review.zh-TW.md)，優先找別家廠商的 AI。只有一家時會先問你。
3. **wefton** 等必要檢查和審查都過了，才依主控的指令在這台電腦合併。
4. **T3 Code** 的新對話預設開放完整存取，仍受專案和供應商限制。分支頂端有變動，合併前得重讀 PR。
5. **Multica** 的 iPhone 版要自行從原始碼建置。
6. **cmux** 的 iPhone 版還在測試。終端機採 GPL-3.0 或後續版本，指定的伺服器元件採 BSL 1.1。
7. **Symphony** 的系統欄列出 Elixir 版提供的執行檔平台，合併方式取自 README 示範。
8. **Gas Town** 分批檢查，通過才合併。在 Windows 上要用 WSL 才能跑完整的 tmux 流程。
9. **Omnigent** 的原生終端機在 Linux 用 bubblewrap，在 macOS 用 Seatbelt，Windows 則限制程序。
10. **一個 AI 加子代理** — 本機 Codex 會用作業系統沙盒，Claude Code 的命令列沙盒要自行開啟。介面和授權見下方說明。

## 什麼時候選別的比較好

- **Orca** — 想從 Slack 回報錯誤，再對照終端機查看測過的 pull request（PR）。
- **Paperclip** — 想替一組代理訂目標，在同一個畫面追蹤預算和花費。
- **T3 Code** — 想追蹤 PR，讓代理處理沒通過的檢查。
- **Ruflo** — 想讓 Claude Code 或 Codex 協調分工不同、共用記憶的代理。
- **Multica** — 想和同事共用代理，在同一張工單上審查修改。
- **Herdr** — 想在斷線後接回多台機器上原來的終端機窗格。
- **Paseo** — 想離開座位後用手機接著看進度。
- **cmux** — 想在 Mac 上直接跳到等你回覆的終端機窗格。
- **Vibe Kanban** — 想在既有看板上逐行回覆修改、預覽程式。公司將關閉，程式碼由社群接手維護。
- **Symphony (OpenAI)** — 想讓服務自動接手 Linear 工單，交回 PR 和測試結果。
- **Gas Town** — 想把排隊等合併的修改分批測試，哪一批沒過就拆開再測。
- **Omnigent** — 想統一限制多個代理的花費或能用的工具。
- **一個 AI 加子代理** — 想讓 Codex 或 Claude Code 分頭查一個小問題，再給你一份答覆。

## wefton 不擅長什麼

- 得用 Linux 或 WSL2，沒有圖形視窗或手機版。
- Claude Code 能當主控，但這一版還不能派工給它。
- 小任務多了協調和審查的回合，可能更耗 token。
- 專案剛起步，還沒有公開的基準測試。

## 查證資料與更正

以下資料於 **2026-12-31** 查閱。比較依據是文件記載的流程，未做同場實測。版本連結指向當天看到的最新正式版，主分支文件可能已介紹更新的功能。

wefton（版本 31ba58f66d）在 2026-12-30 的團隊實測由 Codex 和 Muse 分頭寫程式，交給 agy 審查。後來另一次實測中，整批檢查失敗時主線維持原狀。兩筆修改一起合併，第三筆退回修改後再審。一般模式下，新任務預設為 T2，會送審，較低等級可能免審。測試工作者能看見哪些檔案時使用了替身程式。

若有資料需要更正，請開 issue，註明受影響的流程並附上最新文件連結。

- **Orca** · [README](https://github.com/stablyai/orca) · [授權](https://github.com/stablyai/orca/blob/main/LICENSE) · [v1.4.327](https://github.com/stablyai/orca/releases/tag/v1.4.327)
- **Paperclip** · [README](https://github.com/paperclipai/paperclip) · [授權](https://github.com/paperclipai/paperclip/blob/master/LICENSE) · [v2026.1221.0](https://github.com/paperclipai/paperclip/releases/tag/v2026.1221.0)
- **T3 Code** · [README](https://github.com/pingdotgg/t3code) · [權限](https://github.com/pingdotgg/t3code/blob/main/docs/user/permission-modes.md) · [PR](https://github.com/pingdotgg/t3code/blob/main/docs/user/source-control.md) · [代理](https://github.com/pingdotgg/t3code/blob/main/docs/user/outside-agents.md) · [授權](https://github.com/pingdotgg/t3code/blob/main/LICENSE) · [v0.1.18](https://github.com/pingdotgg/t3code/releases/tag/v0.1.18)
- **Ruflo** · [README](https://github.com/ruvnet/ruflo) · [授權](https://github.com/ruvnet/ruflo/blob/main/LICENSE) · [v3.88.6](https://github.com/ruvnet/ruflo/releases/tag/v3.88.6)
- **Multica** · [README](https://github.com/multica-ai/multica) · [授權](https://github.com/multica-ai/multica/blob/main/LICENSE) · [v0.19.1](https://github.com/multica-ai/multica/releases/tag/v0.19.1)
- **Herdr** · [README](https://github.com/herdrdev/herdr) · [系統](https://herdr.dev/tui/docs/install/) · [應用程式](https://herdr.dev/) · [授權](https://github.com/herdrdev/herdr/blob/master/LICENSE) · [v0.9.5](https://github.com/herdrdev/herdr/releases/tag/v0.9.5)
- **Paseo** · [README](https://github.com/getpaseo/paseo) · [審查](https://paseo.sh/docs/orchestration-workflows) · [安全](https://paseo.sh/docs/security) · [平台](https://paseo.sh/download) · [授權](https://github.com/getpaseo/paseo/blob/main/LICENSE) · [v0.23.2](https://github.com/getpaseo/paseo/releases/tag/v0.23.2)
- **cmux** · [README](https://github.com/manaflow-ai/cmux) · [授權](https://github.com/manaflow-ai/cmux/blob/main/LICENSE) · [v0.65.2.2](https://github.com/manaflow-ai/cmux/releases/tag/v0.65.2.2)
- **Vibe Kanban** · [README](https://github.com/BloopAI/vibe-kanban) · [指南](https://www.vibekanban.com/docs/getting-started) · [公告](https://vibekanban.com/blog/shutdown) · [授權](https://github.com/BloopAI/vibe-kanban/blob/main/LICENSE) · [v0.1.48.1796459290](https://github.com/BloopAI/vibe-kanban/releases/tag/v0.1.48.1796459290)
- **Symphony (OpenAI)** · [README](https://github.com/openai/symphony) · [規格](https://github.com/openai/symphony/blob/main/SPEC.md) · [Elixir](https://github.com/openai/symphony/blob/main/elixir/README.md) · [授權](https://github.com/openai/symphony/blob/main/LICENSE) · [v0.0.3](https://github.com/openai/symphony/releases/tag/v0.0.3)
- **Gas Town** · [README](https://github.com/gastownhall/gastown) · [授權](https://github.com/gastownhall/gastown/blob/main/LICENSE) · [v1.2.1](https://github.com/gastownhall/gastown/releases/tag/v1.2.1)
- **Omnigent** · [README](https://github.com/omnigent-ai/omnigent) · [代理設定](https://github.com/omnigent-ai/omnigent/blob/main/docs/AGENT_YAML_SPEC.md) · [v0.27.0](https://github.com/omnigent-ai/omnigent/releases/tag/v0.27.0)
- **Codex** · [README](https://github.com/openai/codex) · [子代理](https://developers.openai.com/codex/subagents/) · [沙盒](https://developers.openai.com/codex/agent-approvals-security/) · [桌面](https://developers.openai.com/codex/app/) · [授權](https://github.com/openai/codex/blob/main/LICENSE) · [rust-v0.180.0](https://github.com/openai/codex/releases/tag/rust-v0.180.0)
- **Claude Code** · [README](https://github.com/anthropics/claude-code) · [子代理](https://code.claude.com/docs/en/sub-agents) · [沙盒](https://code.claude.com/docs/en/sandboxing) · [遠端操作](https://code.claude.com/docs/en/remote-control) · [授權](https://github.com/anthropics/claude-code/blob/main/LICENSE.md) · [v2.1.358](https://github.com/anthropics/claude-code/releases/tag/v2.1.358)

## 各工具的做法

<details>
<summary>wefton</summary>

主控負責派工，再下令在本機合併。你可以指定必須由別家廠商審查，破例時會留下紀錄。
團隊實測中，wefton 把審過的修改套到最新主線，再跑一次專案檢查才合併。
在 Linux 的檔案測試中，工作者讀得到自己的副本，看不到外面的測試檔。

</details>

<details>
<summary>Orca</summary>

你或代理都能派工，每個工作樹都能配一台雲端虛擬機。
Slack 機器人會交回 PR，最後由誰在什麼條件下合併，官方沒寫。

</details>

<details>
<summary>Paperclip</summary>

Paperclip 能派工給 Claude Code 和 Codex。你可以設定核准流程和花費上限。能否使用沙盒取決於轉接器和執行環境。

</details>

<details>
<summary>T3 Code</summary>

你或外部代理都能開新對話。代理可以追蹤 PR，在檢查失敗時接手處理。

</details>

<details>
<summary>Ruflo</summary>

Ruflo 透過 MCP 連接代理，可以分層指揮，也可以讓同一層的代理互相協調。ruflo-agent 套件提供本機 WebAssembly 沙盒。

</details>

<details>
<summary>Multica</summary>

代理預設會把成果貼在留言裡，將工單送審，由人決定是否採用。Multica 授權在 Apache 2.0 之外，另有代管、商業嵌入和品牌使用條件。

</details>

<details>
<summary>Herdr</summary>

你可以親自操作終端機窗格，也能讓代理開窗格、彼此下指令。
表中的授權適用於終端機專案。

</details>

<details>
<summary>Paseo</summary>

你可以請代理協調工作，挑不同廠商的設定檔來安排審查。
手動流程由你看差異、測試分支，再決定合併哪些修改。可用桌面版、瀏覽器或手機。

</details>

<details>
<summary>cmux</summary>

cmux 能把 Claude Code 團隊成員分別放進窗格，標出哪一格在等你回覆。iPhone 和 Mac 配對後，能從手機接回終端機。

</details>

<details>
<summary>Vibe Kanban</summary>

每個工作區都有分支、終端機和開發伺服器。開 PR 前可以把意見直接送回代理。README 已公告將停止營運，連結的聲明說明公司將關閉，開源專案由社群接手維護。

</details>

<details>
<summary>Symphony (OpenAI)</summary>

示範中，服務從 Linear 接單，啟動代理，在核准前列出 CI 結果和審查意見。規格讓各實作自行決定沙盒政策。Elixir 預覽版有監控面板，供可信任的環境試用。

</details>

<details>
<summary>Gas Town</summary>

Mayor 協調工作，Refinery 分批檢查，拆開沒過的批次，合併通過的修改。
可以選用 Docker，也能從網頁儀表板追蹤佇列進度。

</details>

<details>
<summary>Omnigent</summary>

你可以在同一個工作階段搭配多個代理，請一家廠商的代理審查另一家的成果。
Windows 的程序限制沒有 Linux 和 macOS 那樣的檔案和網路隔離。
可用瀏覽器、Mac 應用程式或手機連線。
Polly 範例會分派工作到不同工作樹，每份修改都交給另一家廠商的代理審查，最後由你合併。

</details>

<details>
<summary>一個 AI 加子代理</summary>

Codex 和 Claude Code 都能分派調查工作，把結果帶回原來的對話。
Codex 有桌面版，這種用法能否以手機操控，官方沒寫。Claude Remote Control 可用瀏覽器和手機。
Codex CLI 採 Apache-2.0，Claude Code 適用 Anthropic 條款。

</details>
