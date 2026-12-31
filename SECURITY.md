# SECURITY.md — how to report a vulnerability / 如何回報安全漏洞

## EN

### Report a problem

Report a security problem privately, so that it can be fixed before the details become public:

- Use https://github.com/alieuidsh/wefton/security/advisories/new (the Security tab, "Report a vulnerability"). The page stays private until a fix is ready. There is no e-mail address and no phone number.
- Do not open a public issue or discussion, and do not post details anywhere public while you wait for a fix.
- Tell us the version (`wefton --version`), your operating system, the steps, and what can happen. Leave out secrets, tokens and sign-in files.
- Supported is the latest 0.1.x release only.
- Maintainers read reports as time allows and promise no date. They agree with you when the details go public.

In scope: the `wefton` program, its sandbox, its check of the runtime list, and the installer. Out of scope: the vendors' own programs (report to the vendor), and wrong permissions that you set on your own computer.

Check a download with SHA256SUMS before you install it ([how](docs/release-verification.md)). The program file carries no code signature.

### What the sandbox protects

On Linux wefton runs the agents it launches in a sandbox. Your own lead runs on the host. The border is what the sandbox can see and reach, and the host's side of the one channel through which an agent talks to wefton. The host takes the agent's identity from its seat, never from what it says. An agent in a sandbox:

- normally writes its own project copy. Check the workspace before reusing it. An agent working directly in your repository can change its `.git` directory, including settings that affect your later Git commands. See [Git limits](docs/security-model.md).
- does not see wefton's data folder (including `<data_dir>/logins/`), your SSH keys, or your terminal's sign-ins and other vendors' sign-ins;
- cannot act as another agent or as you;
- does not see files of the project that its program would load by itself at its start, such as hooks and tool servers ([which ones](docs/project-files.md)). Required checks are not covered: they run the project's own commands and start no vendor program.

wefton confines Git operations on agent-writable repositories. The only supported Git filters are git-lfs and git-crypt. Other filters such as nbstripout are unsupported. In WSL2, wefton refuses projects on `/mnt/c` with protected files. Keep the checkout on the Linux filesystem.
Never use the [built-in browser](docs/browser.md) to sign in to a website. The private desktop opens a separate display for the turn. It does not operate your own desktop. `wefton doctor` prints the install command for any missing packages among xvfb, xauth, dbus-daemon, x11-apps and at-spi2-core.

### Downloads and sign-in

We tested full installations on Ubuntu 22.04 and 24.04, including use through WSL2 on Windows. Other distributions are untested. The [installation instructions](README.md#install) use GitHub Releases. Setup asks which programs to download (about 190–410 MB each, from the [listed sources](docs/first-task.md#download-sources)) and whether to allow search models (about 360 MB from GitHub and Hugging Face, up to about 900 MB with media). Selecting pi authorizes API use billed by the provider.

Run `wefton login <tool>` yourself and open the printed link in your own browser. wefton keeps a separate sign-in per vendor. It leaves your terminal program and that program’s home folder alone. Muse, Grok and Copilot return sign-in files from the sandbox. **wefton checks their format but cannot verify that they belong to the original account.** If you suspect a change, revoke the session with the vendor, run `wefton login logout <tool>` and sign in again.

### What it does not protect

These are known and by design in this version. A report that only repeats them is out of scope.

- **Your local services.** With the default network (`full`) an agent uses the network of your computer. It reaches services on `127.0.0.1`, such as a database, and devices in your home network. Before Linux 6.12 it also reaches abstract Unix sockets, for example of the X server.
- **The agent's own sign-in.** The sign-in of the program that an agent runs on is readable inside its sandbox, also for every command the agent starts. With an open network it can be sent out.
- **What you open.** An agent sees only the project, its tools, the system folders and what you opened with `wefton home open`. It can read all of that, and with an open network send it out; known secrets inside stay hidden. What a program of yours creates in an opened folder or in the project while the agent runs is visible to it until its next turn.
- **What you merge.** Merged code runs with your rights. That includes files which tools run by themselves, such as build scripts and Git hooks. A change of such a file in a dot folder is always reviewed and named to you, unless you switched the review off ([details](docs/project-files.md)); a build script is not.
- **Checks inside the program.** An agent can run a changed copy of wefton. The checks in the program are there so that an honest agent hears the truth early. A way around them counts only if it also reaches the data folder or another agent's channel.
- **Your own coding agent.** It runs outside the sandbox with your rights, and wefton cannot tell it from you.

### Delegating work

Claude Code may lead on the host. It is not a built-in worker in this release. If a running parent task cannot be split, have the lead open separate tasks and check for overlapping work. Code and document search return matches to check against the originals. The [experimental tools](docs/experimental.md) include source-based wiki pages, third-party agents using Agent Client Protocol (ACP) and search in pictures, audio and video.

### A narrower network

You can open a project with the network `none`. Its agents then have no direct network access or access to local services. Codex, Muse, agy, Grok and Copilot stop working, because their models are on the internet; `pi` with an API key reaches its model through wefton. Reading the use of a plan, checking a sign-in and testing a program still use the network of the computer. [How to choose it, and what else an agent can read](docs/sandbox.md).

### Audit log

On Linux, wefton uses file size, identity and change time to spot changes before the next append. An edit of the same size in the same clock tick can escape that check. On Windows, every read and append checks the whole log. Maintenance checks the whole log every 6 hours by default, without using `audit-index.db`. The chain has no secret. A program running as you outside the sandbox can rewrite it in full.

## zh-TW（正體中文）

### 回報問題

發現安全問題時請私下回報，讓問題在細節公開之前先修好：

- 請用 https://github.com/alieuidsh/wefton/security/advisories/new （Security 分頁的「Report a vulnerability」）。修好之前，那個頁面不會公開。沒有電子郵件，也沒有電話。
- 請勿以公開 issue 或 discussion 回報；等待修復期間，也不要在任何公開的地方貼出細節。
- 請附上版本（`wefton --version`）、作業系統、重現步驟，以及可能造成的後果。不要附上密碼、token 或登入檔案。
- 只支援最新的 0.1.x 版。
- 維護者有空時會閱讀回報，不承諾時間。什麼時候公開細節，會先和你商量。

範圍內：`wefton` 程式、它的沙盒、它對執行環境清單的檢查，以及安裝程式。範圍外：各廠商自己的程式（請向該廠商回報），以及你在自己電腦上設錯的權限。

安裝之前請用 SHA256SUMS 檢查下載的檔案（[做法](docs/release-verification.zh-TW.md)）。程式檔沒有程式碼簽署。

### 沙盒保護什麼

在 Linux 上，wefton 啟動的 agent 在沙盒裡執行。你自己的主控在主機上執行。真正的邊界有兩道：沙盒看得到、連得到的東西，以及 agent 和 wefton 溝通的唯一通道在主機的這一端。主機依座位判斷 agent 的身分，不採信它自己的說法。沙盒裡的 agent：

- 一般只寫自己的專案副本。沿用工作目錄前請先核對位置。直接在你的儲存庫裡工作的 agent 能修改 `.git`，影響你之後執行的 Git 指令。詳見 [Git 的限制](docs/security-model.zh-TW.md)。
- 看不到 wefton 的資料目錄（包含 `<data_dir>/logins/`）、你的 SSH 金鑰，以及你終端機與其他廠商程式的登入資料；
- 不能冒充其他 agent 或你；
- 看不到專案中會被它的程式在啟動時自行載入的檔案，例如掛鉤與工具伺服器（[有哪些](docs/project-files.zh-TW.md)）。必要檢查不在此限：它執行專案自己的指令，不啟動任何廠商程式。

wefton 在受限制的環境中對 agent 可寫入的儲存庫執行 Git。Git filter 只支援 git-lfs 與 git-crypt，其他的（例如 nbstripout）不支援。在 WSL2 使用 `/mnt/c` 上的專案，如果裡面有受保護的檔案，wefton 會拒絕開案。請把專案放在 Linux 的檔案系統裡。
請勿透過[內建瀏覽器](docs/browser.md)登入網站。私人桌面會為這一回合另開畫面，不能操作你正在用的桌面。五個套件 xvfb、xauth、dbus-daemon、x11-apps 和 at-spi2-core 如果有缺，`wefton doctor` 會印出安裝指令。

### 下載和登入

Ubuntu 22.04 和 24.04 都實際從頭裝過。Windows 請用 WSL2，其他 Linux 發行版還沒試過。[安裝步驟](README.zh-TW.md#安裝)從 GitHub Releases 下載。設定時先選要用的程式（每家約 190 到 410 MB，見[來源表](docs/first-task.zh-TW.md#下載來源)），再決定要不要下載搜尋模型（從 GitHub 和 Hugging Face 取得，約 360 MB，含影音最多約 900 MB）。選 pi 就表示同意使用按用量計費的 API。

請本人執行 `wefton login <tool>`，用自己的瀏覽器開啟印出的連結。wefton 分開保存各家的登入資料，不動你原本的命令列程式和它的家目錄。Muse、Grok 和 Copilot 會從沙盒交回登入檔。**wefton 會檢查格式，無法確認是不是原來那個帳號。** 懷疑帳號有變時，請先到廠商那裡撤銷這次登入，再執行 `wefton login logout <tool>`，重新登入。

### 沙盒不保護什麼

以下是這一版已知、而且設計上就是如此的情況。只重述這些內容的回報不在範圍內。

- **你電腦上的服務。** 預設網路（`full`）下，agent 使用你電腦的網路，連得到 `127.0.0.1` 上的服務（例如資料庫）和家裡網路上的裝置。在 Linux 6.12 以前，還連得到抽象 Unix socket，例如 X 伺服器的。
- **agent 自己的登入資料。** agent 所用程式的登入資料，在它的沙盒裡讀得到，它執行的每個指令也讀得到。網路開放時可能被送出去。
- **你開放的內容。** agent 只看得到專案、專案的工具、系統資料夾，以及你用 `wefton home open` 開放的內容。這些它都讀得到，網路開放時也送得出去；其中已知的機密仍會隱藏。agent 執行期間，你的程式才在開放的資料夾或專案裡建立的東西，在它的下一個回合之前都看得到。
- **你合併的東西。** 合併後的程式碼以你的權限執行，包括工具會自動執行的檔案，例如建置指令碼和 Git hook。位於點資料夾的這類檔案若有變更，一律會審查並告訴你，除非你關閉了審查（[詳情](docs/project-files.zh-TW.md)）；建置指令碼則不在此限。
- **程式內部的檢查。** agent 可以執行一份改過的 wefton。程式裡的檢查，只是讓誠實的 agent 早點知道不行。繞過這些檢查，要同時碰到資料目錄或別的 agent 的通道才算漏洞。
- **你自己的 coding agent。** 它在沙盒外以你的權限執行，wefton 分不出是它還是你。

### 交辦工作

Claude Code 可在主機上當主控，這一版還不能當內建的工作程式。執行中的任務如果不能拆，請主控分別開新任務，確認沒有重複派工。搜尋程式碼和文件時，請對照原文。[實驗中的功能](docs/experimental.zh-TW.md)包括依來源整理 Wiki、透過 Agent Client Protocol（ACP）和第三方程式收發任務，以及用文字找圖片、聲音和影片。

### 限制網路

你可以用 `none` 網路開啟專案。這樣專案裡的 agent 無法直接連網，也連不到本機服務。Codex、Muse、agy、Grok 和 Copilot 會無法使用，因為它們的模型在網路上；搭配 API 金鑰的 `pi` 透過 wefton 連線至模型。讀取方案用量、檢查登入和測試程式時，仍會使用電腦的網路。[設定方法，以及 agent 還讀得到什麼](docs/sandbox.zh-TW.md)。

### 稽核紀錄

在 Linux 上，wefton 新增事件前會根據檔案大小、身分和變更時間判斷紀錄有沒有改動。如果改動和 wefton 的寫入發生在同一個時鐘刻度，檔案大小也沒變，這一步可能看不出來。在 Windows 上，每次讀取或新增事件都會檢查完整紀錄。維護作業預設每 6 小時檢查一次完整紀錄，不用 `audit-index.db`。這條鏈沒有秘密。以你的身分在沙盒外執行的程式可以整份重寫。
