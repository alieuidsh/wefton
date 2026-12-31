<h1 align="center">wefton</h1>

<p align="center"><img src="docs/assets/cover-zh-TW.png" width="860" alt="你不缺 AI。你缺一隻雪貂。雪貂叼著藍線，跑過兩位工人之間。"></p>

<p align="center">wefton 讓多個 AI 分工修改同一個 Git 專案，一個寫程式，另一個審查，通過後才在本機合併。</p>

<p align="center"><a href="#安裝">安裝</a> · <a href="#第一件工作">第一件工作</a> · <a href="#和其他工具有什麼不同">和其他工具比</a> · <a href="#文件">文件</a> · <a href="README.md">English</a></p>

<p align="center"><strong>17:50 → 17:55</strong> · 實測三家 AI 分工改購物車</p>

<table>
<tr><th align="center" width="287">Codex</th><th align="center" width="287">Muse</th><th align="center" width="287">Antigravity</th></tr>
<tr><td align="center">改折扣規則</td><td align="center">改免運門檻</td><td align="center">審查兩項修改</td></tr>
</table>

<p align="center"><strong>兩項都通過審查，已在本機合併。8 項測試全過。</strong></p>

## 為什麼要用

- **分頭改，互不干擾。** 各用一份專案副本和自己的 Git 分支，改到一半的檔案不會混在一起。
- **只跟一個 AI 對話。** 你熟悉的 AI 當主控，負責派工、回覆其他 AI 的問題。
- **審查沒過，退回原作者修改。** 改好再送審，退回次數達到上限才交給主控決定。
- **合併前一起測。** 兩份修改各自通過後，還能請主控合起來測。專案的必要檢查沒過，預設就不能合併。
- **AI 不碰你的桌面。** 它在獨立的[虛擬桌面（測試版）](docs/desktop.zh-TW.md)開程式、點按鈕、截圖。回合結束後，那個桌面就會關閉。

## 安裝

支援 Ubuntu 22.04、24.04、26.04（x86_64）。

- **Ubuntu 22.04** 先[更新 Git](docs/first-task.zh-TW.md#安裝前)。
- **Windows 11** 在 [WSL2](docs/windows.zh-TW.md) 的 Ubuntu 裡安裝和登入，專案放在 Linux 檔案系統。

安裝沙盒與虛擬桌面所需的系統套件：

```sh
sudo apt update && sudo apt install -y git curl bubblewrap xvfb xauth dbus-daemon x11-apps at-spi2-core
```

```sh
curl -fsSL https://github.com/alieuidsh/wefton/releases/latest/download/install.sh | sh
```

wefton 會裝在 `~/.local/bin`。安裝程式最後會印出 `wefton setup`；如果前一行是 `export PATH=` 開頭，請先執行那一整行。接著進入至少有一個 commit 的 Git 專案，執行：

<!-- WALK: setup -->

```sh
wefton setup
```

依提示選要安裝的 [AI 程式](#支援哪些程式)，只選 Codex 也可以。pi 透過 API 按用量計費。訂閱方案請[另外登入](docs/first-task.zh-TW.md#設定和登入)。

以 Codex 為例，執行 `wefton login codex`，用瀏覽器開啟顯示的連結。登入後再跑一次 `wefton setup`，讓它確認帳號、完成設定。接著執行 `wefton status`，看到 `下一步：wefton guide` 就能派工（英文介面是 `Next:`）。

## 第一件工作

在專案目錄開啟能執行指令的 AI（例如 Codex）當主控，貼上這段話。

> 請執行 `wefton guide`，照指南派工。只改 README，請一個 AI 補上測試指令，再請另一個 AI 審查，照著跑一次，看看有沒有漏掉步驟。啟動其他 AI 前先問我。讓我看修改內容、測試結果和審查意見，等我同意再合併。

1. 主控寫下需求和驗收條件，安排誰改、誰審。
2. wefton 在另一份專案副本執行[必要檢查](docs/checks.zh-TW.md)，檢查時不連網。另一個 AI 試跑 README 的指令。
3. 你[核對結果](docs/first-task.zh-TW.md#合併前要看什麼)並同意後，主控才在本機合併。

另一次實測：Codex 寫好後，Muse 發現它會接受超過 100% 的數字，退回去改，改好才通過。以下是終端機紀錄節錄（這次由腳本代替主控派工）。

```text
12:40:57 TASK_ASSIGN … GOAL: Add textkit.percent.parse_percent(text)
12:41:37 TASK … REPORTED
12:44:18 REVIEW FAIL … it accepts values over 100
12:44:28 ROUTED rework_request … round 1/3
12:45:08 TASK … REPORTED
12:46:28 REVIEW PASS … all five SPEC rules hold
CHECK unittest: exit 0
DONE: COMPLETE … 3 tests passing
```

<table>
<tr><th align="center" width="430">適合</th><th align="center" width="430">不適合</th></tr>
<tr><td>幾項修改能分頭做，合併前要一起測。</td><td>只改個小地方，想省點費用。</td></tr>
<tr><td>想讓另一個 AI 核對需求，指出哪裡要改。</td><td>只有 Claude Code。它能當主控，這版還不能接任務。</td></tr>
<tr><td>用 Ubuntu 或 Windows 11 的 WSL2。</td><td>只用 macOS。目前沒有 macOS 版。</td></tr>
</table>

我們[實測了四個小任務](docs/first-task.zh-TW.md#要花多少錢)。多個 AI 分工約用單一 AI 的 **3.5 倍 token**，適合能分頭做或需要複查的修改。

## 和其他工具有什麼不同

多數工具給你一個視窗，讓你切換多個 AI；wefton 是指令工具，由你熟悉的主控 AI 操作。

wefton 預設讓 AI 在沙盒裡工作，合併前優先找另一家廠商的 AI 審查。

<table>
<tr><th align="center" nowrap width="148">工具</th><th align="center" nowrap width="118">星數</th><th align="center" nowrap width="130">誰在操作</th><th align="center" nowrap width="100">視窗</th><th align="center" nowrap width="122">手機</th><th align="center" nowrap width="112">沙盒</th><th align="center" nowrap width="130">別家審查</th></tr>
<tr><td align="center" nowrap><strong>wefton</strong></td><td align="center" nowrap>剛推出</td><td align="center" nowrap>主控 AI</td><td align="center" nowrap>無</td><td align="center" nowrap>無</td><td align="center" nowrap>✓</td><td align="center" nowrap>優先</td></tr>
<tr><td align="center" nowrap>Orca</td><td align="center" nowrap>22.6 萬</td><td align="center" nowrap>你或 AI</td><td align="center" nowrap>✓</td><td align="center" nowrap>✓</td><td align="center" nowrap>—</td><td align="center" nowrap>—</td></tr>
<tr><td align="center" nowrap>Paperclip</td><td align="center" nowrap>12.6 萬</td><td align="center" nowrap>你或 AI</td><td align="center" nowrap>網頁</td><td align="center" nowrap>✓</td><td align="center" nowrap>看設定</td><td align="center" nowrap>—</td></tr>
<tr><td align="center" nowrap>T3 Code</td><td align="center" nowrap>11.8 萬</td><td align="center" nowrap>你或 AI</td><td align="center" nowrap>✓</td><td align="center" nowrap>✓</td><td align="center" nowrap>無</td><td align="center" nowrap>—</td></tr>
<tr><td align="center" nowrap>Ruflo</td><td align="center" nowrap>8.6 萬</td><td align="center" nowrap>AI 團隊</td><td align="center" nowrap>—</td><td align="center" nowrap>—</td><td align="center" nowrap>—</td><td align="center" nowrap>—</td></tr>
<tr><td align="center" nowrap>Multica</td><td align="center" nowrap>6.2 萬</td><td align="center" nowrap>你</td><td align="center" nowrap>✓</td><td align="center" nowrap>自建 iOS</td><td align="center" nowrap>—</td><td align="center" nowrap>—</td></tr>
<tr><td align="center" nowrap>Herdr</td><td align="center" nowrap>5.7 萬</td><td align="center" nowrap>你或 AI</td><td align="center" nowrap>✓</td><td align="center" nowrap>✓</td><td align="center" nowrap>—</td><td align="center" nowrap>—</td></tr>
<tr><td align="center" nowrap>AI 加子代理</td><td align="center" nowrap>依工具</td><td align="center" nowrap>主代理</td><td align="center" nowrap>依工具</td><td align="center" nowrap>依工具</td><td align="center" nowrap>依工具</td><td align="center" nowrap>—</td></tr>
</table>

— 表示官方文件未記載。按 2026-12-31 的 GitHub 星數排序。[完整比較與資料來源](docs/comparison.zh-TW.md)

## 支援哪些程式

wefton 是免費的開放原始碼命令列工具（CLI）。你可以用現有的訂閱或 API。審查和重做也計入[用量](docs/usage.zh-TW.md)。

<table>
<tr><th width="430">AI 程式與派工代號</th><th width="430">登入指令或 API 設定</th></tr>
<tr><td><strong>Codex</strong> · <code>openai.codex</code></td><td><code>wefton login codex</code></td></tr>
<tr><td><strong>Muse</strong> · <code>meta.muse</code></td><td><code>wefton login muse</code></td></tr>
<tr><td><strong>Antigravity</strong> · <code>google.agy</code></td><td><code>wefton login agy</code></td></tr>
<tr><td><strong>Grok Build 2.x</strong> · <code>xai.grok</code></td><td><code>wefton login grok</code></td></tr>
<tr><td><strong>GitHub Copilot CLI</strong> · <code>github.copilot</code></td><td><code>wefton login copilot</code></td></tr>
<tr><td><strong>pi</strong> · <code>pi.pi</code></td><td><a href="docs/api-routes.zh-TW.md">設定 API 路由</a></td></tr>
</table>

**只用 Codex 也可以。** 一個當主控、一個改程式，確認允許同家審查（[`review.diversity`](docs/review.zh-TW.md#由誰審)）後，第三個 Codex 就能審查。

## 安全與邊界

AI 在沙盒裡用自己的專案副本工作，預設能連網，你也可以[限制網路](docs/sandbox.zh-TW.md#限制網路)。[模型廠商收到的提示詞](docs/sandbox.zh-TW.md#哪些資料可能傳出去)可能包含程式碼和你用 `wefton home open` 開放給 AI 唯讀的檔案內容。wefton 不會推送或部署。

## 文件

<table>
<tr><th width="430">使用 wefton</th><th width="430">維護與開發</th></tr>
<tr><td>

- [從安裝到第一次合併](docs/first-task.zh-TW.md)
- [給 AI 的安裝指南](INSTALL_FOR_AGENTS.md) · [按情境找功能](docs/features.zh-TW.md)
- [角色](docs/roles.zh-TW.md) · [設定](docs/settings.zh-TW.md) · [共用技能](docs/skills.zh-TW.md)
- [批次指令](docs/batch.zh-TW.md) · [瀏覽器](docs/browser.md#正體中文) · [實驗功能](docs/experimental.zh-TW.md)

</td><td>

- [疑難排解](docs/troubleshooting.zh-TW.md) · [備份](docs/data-folder.zh-TW.md#備份) · [解除安裝](docs/data-folder.zh-TW.md#解除安裝)
- [從原始碼建置](CONTRIBUTING.zh-TW.md#建置與檢查) · [打包](docs/release-checklist.md#package) · [驗證發行套件](docs/release-verification.zh-TW.md)
- [回報安全問題](SECURITY.md) · [版本紀錄](CHANGELOG.md)
- [Apache-2.0 授權條款](LICENSE) · [NOTICE](NOTICE)

</td></tr>
</table>

<p align="center">動手試試：<a href="docs/first-task.zh-TW.md#請-ai-修一個錯誤">修改表單，讓 2 月 29 日出生的人也能註冊</a></p>
