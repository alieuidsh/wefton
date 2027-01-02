<h1 align="center">wefton</h1>

<p align="center"><img src="docs/assets/cover-zh-TW.png" width="860" alt="你不缺 AI。你缺一隻雪貂。雪貂叼著藍線，跑過兩位工人之間。"></p>

<p align="center"><a href="#安裝">安裝</a> · <a href="#第一件工作">第一件工作</a> · <a href="README.md">English</a></p>

**wefton 是命令列工具，由你慣用的 AI 來跑。** 這個 AI（Codex、Claude Code 這類）當主控：寫好任務，派給同一個 Git 專案裡的其他 AI，有的改程式、有的審查；必要檢查和審查都放行了，才在本機合併。

安裝、設定、登入、看狀態，你只做一次。之後你只跟主控說話，`wefton` 指令由主控來下。

## 為什麼要用

AI 說「做好了」，是不是真的，還得你自己去查。wefton 就用在這一刻：在這裡，「做好了」只是一份回報。

<table align="center">
<tr><th width="430">遇到</th><th width="430">wefton</th></tr>
<tr align="center"><td>做事的 AI 回報成功，<a href="docs/checks.zh-TW.md">必要檢查</a>卻沒過</td><td>拒絕合併。檢查是 wefton 自己跑的，<br>在另一份專案副本裡，不連網。</td></tr>
<tr align="center"><td>審查之後，內容又改了</td><td>拒絕合併，並印出下一步。<br>改過的內容要重新審查。</td></tr>
<tr align="center"><td>審查沒過</td><td>連同審查意見退回原作者。<br>檢查或審查沒過，預設共用三輪，之後由主控決定。</td></tr>
</table>

**三份修改，審查都過了。合在一起檢查，沒過。**

小型示範專案，前後約十一分鐘：

<table align="center">
<tr><th width="430">AI</th><th width="430">改了什麼</th></tr>
<tr align="center"><td>Codex</td><td>加了折價券</td></tr>
<tr align="center"><td>Muse</td><td>寫了收據，用到 <code>total</code></td></tr>
<tr align="center"><td>Codex</td><td>把 <code>total</code> 改名成 <code>subtotal</code></td></tr>
</table>

三份之間沒有文字衝突。主控要求合起來檢查，wefton 跑了，沒過；這時 `main` 還沒動。兩份先合併。主控把收據退回給 Muse，複審通過後才合併。最後 `main` 上六個測試都過。

## 安裝

支援 Ubuntu 22.04、24.04、26.04（x86_64）；Windows 11 在 WSL2 裡用。

- **Ubuntu 22.04** 先[更新 Git](docs/first-task.zh-TW.md#安裝前)。
- **Windows 11** 在 [WSL2](docs/windows.zh-TW.md) 的 Ubuntu 裡安裝和登入，專案也放在 Linux 檔案系統。

先裝系統套件。bubblewrap 給沙盒用，後面五個給[虛擬桌面](docs/desktop.zh-TW.md)用：

```sh
sudo apt update && sudo apt install -y git curl bubblewrap xvfb xauth dbus-daemon x11-apps at-spi2-core
```

```sh
(cd "$(mktemp -d)" &&
  U=https://github.com/alieuidsh/wefton/releases/latest/download &&
  curl -fsSLO "$U/install.sh" && curl -fsSLO "$U/SHA256SUMS" &&
  sha256sum --check --ignore-missing SHA256SUMS &&
  sh install.sh)
```

wefton 會裝在 `~/.local/bin`。安裝程式最後會印出 `wefton setup`；如果它的上一行是 `export PATH=` 開頭，先執行那一整行。接著進到至少有一個 commit 的 Git 專案，執行：

<!-- WALK: setup -->

```sh
wefton setup
```

照提示選要裝的 [AI 程式](#支援哪些程式)，只選 Codex 也可以。

照[下表](#支援哪些程式)逐一登入你選的程式，或設定 pi。以 Codex 為例：執行 `wefton login codex`，用瀏覽器打開它給的連結登入。登入後再跑一次 `wefton setup`，讓它確認帳號、完成設定。接著執行 `wefton status`，看到 `下一步：wefton guide`（英文介面是 `Next:`）就好了，那一步由主控來做。

## 第一件工作

在專案目錄打開你自己裝好、能執行指令的 AI（例如 Codex），讓它當主控，貼上這段話。

> 請執行 `wefton guide`，照指南派工。只改 README：請一個 AI 把專案的測試指令寫進去，再請另一個 AI 審查，把那條指令照原樣跑一次。啟動其他 AI 前先問我。讓我看修改內容、測試結果和審查意見，等我同意再合併。

1. 主控寫下需求和驗收條件，安排誰改、誰審。
2. wefton 在另一份專案副本跑[必要檢查](docs/checks.zh-TW.md)，不連網。審查的 AI 照 README 的指令實際跑一次。
3. 你[核對結果](docs/first-task.zh-TW.md#合併前要看什麼)，同意了，主控才在本機合併。

接著修一個真的 bug：[修改表單，讓 2 月 29 日出生的人也能註冊](docs/first-task.zh-TW.md#請-ai-修一個錯誤)

## 和其他工具有什麼不同

很多工具給你一個視窗，讓你同時開好幾個 AI。wefton 則是把指令交給你自己的 AI。

做事的 AI 都在沙盒裡跑。你有登入別家時，審查優先找別家的 AI。

[完整比較與資料來源](docs/comparison.zh-TW.md)

## 支援哪些程式

wefton 免費，開放原始碼。各家 AI 程式用你自己的訂閱；pi 用多少付多少，付給 API 供應商。多個 AI 分工比較耗 token：[四個小任務實測是單一 AI 的 3.5 倍](docs/first-task.zh-TW.md#要花多少錢)。

<table align="center">
<tr><th width="430">AI 程式與派工代號</th><th width="430">登入指令或 API 設定</th></tr>
<tr align="center"><td><strong>Codex</strong> · <code>openai.codex</code></td><td><code>wefton login codex</code></td></tr>
<tr align="center"><td><strong>Muse</strong> · <code>meta.muse</code></td><td><code>wefton login muse</code></td></tr>
<tr align="center"><td><strong>Antigravity</strong> · <code>google.agy</code></td><td><code>wefton login agy</code></td></tr>
<tr align="center"><td><strong>Grok Build 2.x</strong> · <code>xai.grok</code></td><td><code>wefton login grok</code></td></tr>
<tr align="center"><td><strong>GitHub Copilot CLI</strong> · <code>github.copilot</code></td><td><code>wefton login copilot</code></td></tr>
<tr align="center"><td><strong>pi</strong> · <code>pi.pi</code></td><td><a href="docs/api-routes.zh-TW.md">設定 API 路由</a></td></tr>
</table>

**只用 Codex 也可以。** 一個當主控、一個改程式，確認允許同家審查（[`review.diversity`](docs/review.zh-TW.md#由誰審)）後，第三個 Codex 就能審查。Claude Code 可以當主控，這版還不能接任務，要搭配上表任一家。

## 安全與邊界

做事的 AI 在 bubblewrap 沙盒裡跑，各有自己的專案副本和分支。它看得到專案，還有你用 `wefton home open` 開放唯讀的檔案；SSH 金鑰、雲端登入資料、別家 AI 的登入資料和 `.env` 檔，它都看不到。合併之前，你的工作目錄和 `main` 不會動。wefton 不推送，也不部署。

沙盒可以連網，你可以[限制網路](docs/sandbox.zh-TW.md#限制網路)。AI 讀到的內容，包括你開放唯讀的檔案，都可能傳給模型廠商，見[說明](docs/sandbox.zh-TW.md#哪些資料可能傳出去)。

## 文件

<table align="center">
<tr><th width="430">使用 wefton</th><th width="430">維護與開發</th></tr>
<tr><td>

- [從安裝到第一次合併](docs/first-task.zh-TW.md)
- [給 AI 的安裝指南](INSTALL_FOR_AGENTS.md) · [按情境找功能](docs/features.zh-TW.md)
- [角色](docs/roles.zh-TW.md) · [設定](docs/settings.zh-TW.md) · [共用技能](docs/skills.zh-TW.md)
- [批次指令](docs/batch.zh-TW.md) · [瀏覽器](docs/browser.md#正體中文) · [實驗功能](docs/experimental.zh-TW.md)
- [要花多少錢](docs/first-task.zh-TW.md#要花多少錢) · [用量](docs/usage.zh-TW.md)

</td><td>

- [疑難排解](docs/troubleshooting.zh-TW.md) · [備份](docs/data-folder.zh-TW.md#備份) · [解除安裝](docs/data-folder.zh-TW.md#解除安裝)
- [從原始碼建置](CONTRIBUTING.zh-TW.md#建置與檢查) · [打包](docs/release-checklist.md#package) · [驗證發行套件](docs/release-verification.zh-TW.md)
- [回報安全問題](SECURITY.md) · [版本紀錄](CHANGELOG.md)
- [Apache-2.0 授權條款](LICENSE) · [NOTICE](NOTICE)

</td></tr>
</table>
