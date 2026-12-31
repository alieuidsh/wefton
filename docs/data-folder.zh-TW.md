# wefton 在資料目錄裡放了什麼

[English](data-folder.md)

除非你另選位置，Linux 上的資料目錄是 `~/.local/share/wefton`。以下是 wefton 在最上層建立的全部項目；有需要時才會出現。

## 空間不足時

一般寫入可以釋放 `.disk-reserve` 預留的 1 MiB。只有 `status`、`inbox`、`maintenance`、`task close` 和 `runner stop` 能釋放 `.disk-recovery` 另存的 1 MiB。在 Linux 上，即使磁碟還有空間，檔案數量也可能達到上限。這時 wefton 會刪除 `.disk-inodes/` 裡的空檔案來釋出 inode。清出空間後，wefton 會重新建立這些預留檔案。若指令顯示變更已儲存、稽核紀錄待寫入，請在清出空間後執行 `wefton status` 補寫紀錄。

## 席位資料夾

工作席位的資料夾不存在時，下次指派會從專案目前的主分支重新建立。指令會提醒你，僅留在原資料夾中且尚未 commit 的修改可能已遺失。若報告或交接記錄了只存在於遺失資料夾中的成果，指令會列出受影響的任務，以及如何捨棄該成果後繼續。

一般更新會將原本乾淨的副本移到單一的 `.replaced-<name>` 資料夾，不發通知。更新中斷時，下次使用會在席位旁最多保留一份遺留資料夾（`.kept-<name>`，較新的會取代較舊的），並在主控收件匣告知位置一次。舊席位尚未進主分支或尚未 commit 的內容會另外保留並告知。收件匣已滿時，通知會等候空間，並在之後使用席位時重試。無關的相鄰資料夾不會被動到。

用 `wefton maintenance --only cleanup --kind worktree --project <id> --actor human:<name> --dry-run` 預覽將移除的已退役 Git 連結工作樹。預覽會排除獨立副本、未指定強制移除時有尚未 commit 的修改的工作樹，以及沒有任何遠端追蹤分支包含其最新的 commit 的工作樹。實際移除前會取得鎖並再次檢查，使用中或已有變動的工作樹仍可能略過。

## 會自己清掉的東西

排程清理只檢查資料目錄內的 `runs/` 與 `temp/`。已結束回合的紀錄超過 `retention.run_log_days`（預設 14 天）、暫存檔超過 `retention.temp_days`（預設 7 天）才會移除。檔名必須含有 wefton 的執行或回合識別碼，副檔名分別為 `.log` 與 `.tmp`。暫存檔也可用 `tmp_` 識別碼。配對的 JSON 檔必須能確認專案、席位及回合已結束，清理後仍會保留。忙碌席位的檔案、稽核或關卡需要的證據也會保留。

執行器分別記錄兩個資料夾的掃描進度。即使超過容量上限，排程也不會清理工作副本、分支、Git 引用、派工封包、回覆或報告。

## 預覽及手動清理

執行 `wefton maintenance --project <id> --actor human:me --only worktrees --dry-run` 預覽退役席位副本及建置快取。確認後移除 `--dry-run` 再執行。把 `worktrees` 改為 `review-copies` 可清理過期的審查副本，改為 `integration-branches` 可清理已合併的批次分支，改為 `prune` 可清理過期檔案、派工封包、報告與回覆並套用容量上限，改為 `storage` 可維護資料庫與紀錄。中斷後可重跑同一指令。已移到指定位置的項目會接續移除，仍在原處的副本會重新檢查。

Git 暫存區的版本若與 HEAD 及磁碟上的檔案都不同，wefton 會保留副本並說明原因。請先把要保留的版本做成 commit，再重試。

席位自己的專案副本（`worktrees/`）在席位退役且沒有未結任務後移除。第一次手動清理只記錄時間，隔一天才開始移除。移除前，副本裡你的分支沒有的每個 commit，以及尚未 commit 的變更（另做成一個 commit），都會存進你專案儲存庫的 `refs/wefton/kept/`。稽核紀錄每份副本一行，附上取回內容的指令。保留的 ref 存 90 天，最多保留最新的 100 個。

以下情況副本會留著：有程序正在裡面工作；裡面有子模組或另一個儲存庫；有建置產物（`target`、`node_modules`、`.venv`、`__pycache__`、`dist`、`build`）以外、被 git 忽略的檔案（保留 7 天，絕不寫進歷史）。專案可用 `retention.copy_build_folders` 設定列出自己的建置資料夾（至多 32 個資料夾名稱，附加在內建清單之後）。忽略檔案留住副本時，會把檔名和大小告知主控一次。要保留某份副本：`touch <副本>/.wefton-keep`。

每一輪至多移除 8 份副本，2 分鐘後不再開始新的移除；下一輪會繼續處理剩下的。副本內容無法保存時，副本會留著。`wefton doctor` 的 `copies` 會列出已移除的副本（含大小與取回指令）、留下的副本與原因，以及無法移除的副本與原因。沒有席位擁有的資料夾（當機後席位不明）只會保留並告知，永遠不會自己移除。

手動清理工作副本時，建置快取（`cargo-targets/`）上限為剩餘磁碟的十分之一，至少 10 GB、至多 200 GB（可用專案設定變更）；最久未用的先刪，使用中的不刪。

## 資料夾

- `.disk-inodes`
- `agent-state`
- `audit-archive`
- `audit-segments`
- `batch`
- `browser`
- `browser-control`
- `budget`
- `cache`
- `cargo-cache`
- `cargo-targets`
- `cargo-targets-evicted`
- `config`
- `control`
- `credentials`
- `dispatch-packs`
- `dispatcher`
- `downloads`
- `evidence`
- `home-left-out`
- `host-service`
- `image-cache`
- `image-identities`
- `index`
- `integration`
- `libraries`
- `locks`
- `login`
- `login-codex`
- `logins`
- `logs`
- `message-failures`
- `models`
- `mods`
- `object-leases`
- `plugin-state`
- `prepared-runtimes`
- `project-masks`
- `projects`
- `red-list-acl`
- `replies`
- `reports`
- `review-copies`
- `review-copies-retained`
- `review-trust`
- `runner`
- `runs`
- `runtimes`
- `sandbox`
- `sandbox-hosts`
- `sandbox-probe`
- `scratch`
- `seat-marks`
- `seat-skills`
- `set-aside`
- `skill-source`
- `spaces`
- `temp`
- `tls-roots`
- `tmp`
- `usage`
- `verify`
- `win-space-acl`
- `window-acl`
- `windows-candidate`
- `worktrees`

## 檔案

- `.disk-recovery`
- `.disk-reserve`
- `audit-index.db`
- `audit-segments.json`
- `audit.jsonl`
- `audit.log`
- `check-copy-holds.lock`
- `community-admissions.json`
- `community-audit.jsonl`
- `context.json`
- `credentials.lock`
- `home-note.txt`
- `home-openings.json`
- `index-exclusions.txt`
- `kernel-key-names`
- `launch-times.log`
- `launch-times.log.1`
- `library-registry.lock`
- `local-admissions.json`
- `maintenance.lock`
- `mcp-audit.jsonl`
- `models-missing.json`
- `optimizer.json`
- `optimizer.lock`
- `project-memory.lock`
- `red-list.txt`
- `restore-incomplete`
- `runtime-list.json`
- `runtime-list.seq`
- `sandbox.json`
- `secret.key`
- `update-policies.json`
- `usage-pool-sources.lock`
- `usage.json`
- `usage.lock`
- `wefton.db`
- `wefton.db.init.lock`
- `windows-switch-codex.json`

## 名稱中有變動部分（`*`）

- `audit-index.db-*`
- `wefton.db-*`
- `lifecycle-claim-*.lock`
- `lifecycle-events-*.lock`
- `lifecycle-relaunch-*.lock`
- `lifecycle-stop-intent-*.lock`
- `lifecycle-trees-*.lock`
- `audit-*.log`
- `audit-*.log.gz`
- `audit-*.jsonl.gz`
- `.acp-model-*`
- `.audit-migrate-*`
- `.context.json.*-tmp`
- `.red-list.tmp.*`
- `.wefton-*.tmp`
- `.wefton-*.tmp-journal`
- `secret.key.*.tmp`
- `audit-segments.json.tmp.*`
- `wefton.db.pre-upgrade-*.sqlite`

知識庫的選用元件（見 [library.zh-TW.md](library.zh-TW.md)）放在 `models`，以及 `runtimes` 底下的 `onnxruntime` 與 `.parts-stage`（未完成的下載）。磁碟清理不會刪除它們。

清單上檔案的鎖定檔以 `.lock` 結尾，寫到一半的替代檔以 `.tmp` 或 `.new` 結尾。中斷的 setup 留下的空檔或不完整檔案，會在名稱後加上 `.cut` 保留。

資料目錄之外，`~/.local/state/wefton` 記錄代理曾可寫入的儲存庫，讓它們的設定永遠不再被信任。解除安裝會保留這份清單。

## 稽核紀錄

在 Linux 上，`audit-index.db` 記住上次驗證到的事件。檔案大小、身分和變更時間都沒變的部分，wefton 可以略過。wefton 停止時可以刪掉這個索引。在 Windows 上，每次讀取或新增事件都會檢查完整紀錄。維護作業預設每 6 小時也會檢查一次完整紀錄，發現紀錄鏈斷掉就會回報該次作業失敗。

## 備份

`wefton backup create --output <path> --key-file <path>` 建立備份，`wefton backup restore <path> --data-dir <path> --key-file <path>` 還原備份。

wefton 自己的廠商登入存放區（`logins/<vendor>/`，資料夾權限 `0700`、檔案權限 `0600`）不會納入備份，也對 agent 沙盒隱藏，避免憑證進入備份封存檔。還原到新的資料目錄後，請執行 `wefton login <tool>` 重新登入；要登出請執行 `wefton login logout <tool>`。

`wefton.db` 旁的升級前 SQLite 快照不是可供 `backup restore` 使用的備份目錄。還原它會遺失快照之後寫入的紀錄。請先結束所有 wefton 處理程序：用 `wefton runner stop --project <id> --data-dir <path>` 停止每個專案，再用 `host-service stop --project <id> --data-dir <path>` 停止 Linux 主機服務。若任一停止動作失敗，請在每個使用該資料目錄的處理程序都結束前不要繼續，並避免自動重啟。在 POSIX shell 中，於存放區旁建立新資料夾，將 `wefton.db` 及任何存在的 `wefton.db-wal`、`wefton.db-shm` 移入該資料夾（不要刪除），再將快照複製為 `wefton.db`。若途中中斷，請保持 wefton 停止並完成剩餘步驟；切勿將還原後的存放區移入保留資料夾。完成後以 `wefton runner start --project <id> --data-dir <path>` 重新啟動，並執行 `wefton status --data-dir <path>` 檢查。拒絕訊息會印出該存放區的實際路徑與指令。

在 Windows 上請使用 PowerShell：用 `New-Item -ItemType Directory` 建立保留資料夾，用 `Move-Item -LiteralPath` 移動這三個存在中的檔案，再用 `Copy-Item -LiteralPath` 複製快照。拒絕訊息會印出實際路徑。本版本 Windows 沒有主機服務；停止、失敗處理、重新啟動與檢查的注意事項相同。

備份以你保存在備份之外的金鑰簽署。`--key-file` 可使用任何至少含 32 個隨機位元組的檔案。在 Linux 上，例如 `head -c 32 /dev/urandom > backup.key`；在 Windows PowerShell 中，例如 `$rng = New-Object Security.Cryptography.RNGCryptoServiceProvider; $key = New-Object byte[] 32; $rng.GetBytes($key); [IO.File]::WriteAllBytes('backup.key', $key)`。備份只記錄金鑰的指紋，因此 `backup verify` 與 `backup restore` 需要同一個金鑰檔案。舊版建立的備份內含自己的金鑰，無法證明其完整性：請建立新的備份，若本人仍決定還原，須加上 `--accept-unverified --actor human:<name>`，還原後的稽核紀錄會留下這次決定。`backup verify` 證明備份由你的金鑰建立且未被更改，但不證明它是你最新的備份。若備份或還原失敗，清理只會移除本次命令所建立的項目：命令未建立的內容不會被刪除，目標資料夾會保留並在錯誤中指明。

## 更新

在 Linux 上，`wefton update --check` 會顯示已安裝的版本與最新發行版本。執行 `wefton update` 會驗證發行檔案，再由 `install.sh` 在原本的安裝目錄替換程式。若尚未發布任何版本，這兩個命令會說明狀況並保留原程式；發行通知與 `doctor` 也會顯示相同資訊。更新會保留專案、資料與登入狀態。更新後請重新啟動執行中的 runner（先 `wefton runner stop`，再 `wefton runner start`）；在此之前它無法開始新的回合。只有主機上的人員可以安裝更新，請執行 `wefton update --actor human:<name>`；持有有效租約的專案主控也會被拒絕並看到這個指令。如果是透過套件或從原始碼安裝，請用原本的安裝方式更新。

在 Linux 上，runner 每天最多檢查一次相同的發行位址，發現較新版本時會通知主控；它不會自動安裝。在專案設定中將 `runtimes.wefton_release_check` 設為 `false` 可關閉檢查。Codex 暫停或每週用量超過 90% 時，用量報告或暫停通知會列出社群的重設公告網站；wefton 不會連線到該網站。

## 解除安裝

在 Linux 主機上，先停止各專案的執行器，等候席位完成工作。用要移除的那一份程式執行 `wefton uninstall`，檢查清單後，再用列出的指令確認。執行器或席位仍在工作時，程式會拒絕移除。沙盒內的代理不能解除安裝。

程式只查看自己安裝位置下的 `share/wefton/installed` 紀錄。只有路徑與內容都符合 `install.sh` 紀錄的執行檔才會移除。若登入時自動啟動的服務檔與連結完全符合這份程式和所選資料目錄，會先移除連結，再移除服務檔，最後移除執行檔。變更過或來源不明的檔案會列出並保留。其他安裝與所有資料夾（包括空資料夾）都會保留。

若中斷，請用同一程式重新執行 `wefton uninstall` 並確認剩餘項目。若程式已不在，移除就已完成。

安裝紀錄與資料目錄都留在原處，包含專案紀錄、登入副本、下載檔、執行環境與技能副本。顯示的大小是實際佔用磁碟空間的有界計數，分為已下載的程式和模型、專案紀錄和登入資料兩行。程式會印出刪除資料夾的指令（先加寫入權限，唯讀的執行環境快照也會刪除），但絕不自行執行。此資料目錄的空執行切片會停止；仍在運作的切片會列出。

## 給下一個版本（讓這一版仍可讀）

- 保留 `store_meta` 的這些鍵與數字下限；只有舊版讀取會誤讀時，才提高 `format_read_min`。
- 保留 `records` 資料表與舊版 SELECT 會用的欄位；新增資料表與欄位，不要移除既有的。
- 讓 SQLite `user_version` 的升級保持可讀：這一版先讀標記，符合讀取下限就開啟。
- 備份 manifest 的 `format` 保持數字且只增不改；舊版把較新的格式當「較新」拒絕，絕不當成損壞。
- 升級前備份留在存放區旁，名稱為 `wefton.db.pre-upgrade-<from>-to-<to>-<nanos>-<pid>.sqlite`。
