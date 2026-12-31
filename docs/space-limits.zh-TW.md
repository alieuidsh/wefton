# 空間限額（公開）

每個代理沙盒都在限額下執行：記憶體、CPU、處理程序與磁碟。本文件描述程式碼實際執行的內容，以及 `wefton project limits spaces` 顯示的資訊。所有譯本中的程式碼識別符維持英文。

## 啟動沙盒只有一種方式

在 Linux 上，每個沙盒都經由唯一的限額啟動路徑建立（`crates/isolation-backends/src/bwrap_scope.rs`，`Scope::detect` 加 `wrap`），沒有設定限額就無法呼叫：未設定限額時啟動會被拒絕（`launch_limits_unavailable`）。同一個呼叫也攜帶產品系統呼叫過濾器（`SealedFilter`）：沒有任何呼叫能在沒有設定限額、沒有過濾器的情況下啟動沙盒；過濾器無法建立時啟動會被拒絕（`sandbox_seccomp_unavailable`，範圍無回應時為 `sandbox_user_scope_unavailable`）。檢查啟動與其他啟動一樣，帶有範圍、限額與過濾器。短小的輔助程式使用固定的小額預算，而非由呼叫方指定：探測用 `ScopeLimits::probe`（記憶體 1g、處理程序 128 個），工具伺服器用 `ScopeLimits::tool`（記憶體 2g、處理程序 128 個）。`xtask check-sandbox-limits` 檢查守住這條規則：任何未經限額路徑密封的 `bwrap` 直接構造或 `bwrap` 啟動請求都會被拒絕。替身執行測試會在執行期間讀取 `/sys/fs/cgroup`，斷言執行器之下的每個 `bwrap` 都設定了 `memory.max` 與 `pids.max`，且其參數列出 `--seccomp`；工具伺服器測試則在存活的客戶端身上讀到 `Seccomp: 2`。

有兩種啟動刻意留在 cgroup 範圍之外：受限的主機 `git`（處理程序層：命名空間加上經 fd 9 傳遞的產品過濾器，再加上 `prlimit` 上限——位址空間 4g、檔案大小 4g、CPU 120 秒——但沒有範圍，因其不能依賴擁有範圍的層；由檢查的 must-contain 與執行測試圍住，後者會斷言其上限）與主機媒體轉碼（`ffmpeg`）。兩者都是有記錄的例外，而非疏漏。

## `spaces` 怎麼說

`wefton project limits spaces --project <id> --space <agent-id> --json` 以淺白的文字回答：

- `running`：沙盒正在執行。`idle`：目前沒有沙盒在執行；隨後列出上一回合的限額、最高用量與違規。`never started since the limits update`：此代理自限額更新後尚未啟動。
- 上一回合結束時會存下最後量到的尖峰（記憶體、處理程序、CPU 時間，`finalMemoryPeak`、`finalPidsPeak`），因此事後仍可得知。最終讀取成功的已結束回合會說 `no breach`；否則列出違規次數與最近一次的日期，或說明最終讀取失敗、是否有違規未知。
- 每次違規都附上查看其空間的命令（`inspect wefton project limits spaces --space <id>`，JSON 欄位 `inspectCommand`）。因違規而停止的回合會以原因與命令作結：`last turn ended: disk over budget; inspect with ...`。

## 磁碟：計入什麼、警告、停止

席位預算（`disk.worker` 或 `disk.reviewer`）計入工作區、磁碟上的暫存資料，以及席位仍開啟、但已取消連結的檔案區塊。Linux 上保留的 Cargo 建置資料夾（`kept_builds`）計入既有的 Cargo 快取上限，並受整體快取上限及磁碟保留空間約束。例如，`wefton project limits set retention.build_cache_project_gb=16 --project <id> --actor <actor>` 會將專案上限設為 16 GiB。保留資料夾另有自己的項目數上限：`wefton project limits set retention.build_cache_project_entries=200000 --project <id> --actor <actor>`（預設 100000）。

空間檢視顯示席位的用量與預算使用百分比。JSON 中的 `keptBuildCacheBytes` 與 `keptBuildEntries` 分別列出建置快取的大小和項目數。`entries.worker` 與 `entries.reviewer` 只計算席位的項目。位於 tmpfs 上的暫存區及家目錄使用記憶體。磁碟走訪有上限，仍在計數時會顯示用量下限。硬連結的區塊只計入磁碟用量一次。

若席位工作已達預算，wefton 會在執行環境啟動前拒絕本回合，並顯示實測用量及如何調高預算。啟動時，保留的建置資料夾會保留原狀。回合執行中，監視器採用首次完整計數作為起始用量。位元組或項目數的增量超過個別上限時，回合會停止並顯示建置快取的專屬原因。回合結束後，主機最多花五秒檢查本回合的快取位置。工作區維護使用相同的檢查。無人使用的位置若經計數確認超過適用上限，就會清除。含有掛載點的位置會保留，並由維護作業記錄。

席位用量達預算 80% 時，磁碟行會警告（`live.diskNearBudget`）。執行中的回合達到席位位元組或項目數上限時，監督器會停止該回合。執行中的監視器會將建置資料夾和開啟未命名的檔案計入實體用量的增長，用於判斷主機可用空間下限。啟動前的下限檢查只測量席位用量。可用空間低於 1 GiB 時，若增長最多的空間增加至少 256 MiB，就停止該空間，否則停止唯一無法完整計數的空間。其餘情況下，新回合會等待磁碟騰出空間。

因限額停止時，主控會收到資源名稱、實測用量、預算，以及查看與處理的命令。空間檢視會顯示違規紀錄。

## CPU：鍵、機器預設值、兩層

CPU 依角色以核心數設定，可用半數：`cpu.worker`、`cpu.reviewer` 與 `cpu.check`（0.5 至 64，如 `6` 或 `6.5`），與記憶體和磁碟一樣驗證與顯示，下次啟動生效。未設定 `cpu.check` 時，檢查採用它所屬角色的設定值。資源池有自己的鍵：`cpu.total`（1 至執行緒數，預設為下方計算出的池）。

CPU 資源池取邏輯處理器數減 2 和處理器數四分之一兩者中較大者。預設除以 8，若專案有設定 `runner.maxConcurrent`，則改除以設定值。工作者至少 2 核、至多 8 核，審查者與檢查取其半，至少 1 核。記憶體額度則以主機記憶體的一半除以相同的數值。

Linux 每滿 2 GiB 記憶體可同時執行一個回合，先以邏輯處理器數為上限，再將結果限制在 4 到 64 之間。例如 16 GiB、8 執行緒可同時執行 8 個回合。自動計算不會改變每位工作者的 CPU 與記憶體額度。Windows 因工作階段會占用資料夾，一次只能執行一個回合。

用 `wefton settings show --project <id>` 或 `wefton runner status --project <id>` 查看實際上限與來源。`wefton doctor` 顯示機器預設值與各專案的自訂值。使用者或領隊可用 `wefton settings set runner.maxConcurrent 12 --project <id> --actor <actor>` 設定 1 到 100 的整數，改用 `default` 即恢復自動計算。達到上限或可用記憶體不足時，排隊的回合會等到有空位且記憶體足夠才自動啟動，執行中的回合會繼續。

同一次執行的所有代理共用一個屬於自己的 systemd 使用者切片（`--slice=`，名稱來自資料目錄，因此兩個安裝永不共用）。切片以資源池作為其 CPU 配額（執行緒數減保留數，如計算），在第一個範圍啟動前設定，數字變動時再次設定。每個範圍都在它之下啟動：回合、用量探測、專案檢查、tier-2 解析器。

每個範圍只帶自己角色的 CPU 權重，因此競爭的代理依權重分享池，而單獨的代理可用盡閒置資源；因每個代理權重都低於核心預設值 100，桌面永遠優先。預設沒有範圍帶自己的配額。當有人設定了 `cpu.worker`、`cpu.reviewer` 或 `cpu.check`，那就是該範圍在權重之外的硬性上限（CPU 配額）：人設的鍵說到做到。輔助程式（探測、工具）維持每次固定小預算。在核心無法分享的地方（Windows 工作），每代理速率維持硬性。

最近一分鐘內超過一半的 CPU 週期被節流時，`spaces` 與 `runner status` 會如實說出卡點。被自己的上限拖慢，行會點名該鍵與調高的命令（`project limits set cpu.worker=<cores>`、`cpu.reviewer=<cores>` 或 `cpu.check=<cores>`）。被切片拖慢，行會說所有代理共用 wefton 可用的 N 核心，並附上池的鍵（`project limits set cpu.total=<cores>`）。絕不給出解不了卡點的命令。

沒有切片可用時（此使用者沒有 CPU 控制器），範圍只以權重執行，doctor 會用一行說明；不會因此拒絕啟動。

## 記憶體：可能建置的審查

審查者預設使用較小的審查預設值（2g），除非審查可能建置：當專案設定了檢查，審查者改用工作者的記憶體預設值（6g），因為在 2g 下建置會死去。明確的 `memory.reviewer` 值仍優先。

## 密封失敗即探測失敗

版本、結構與說明探測都在密封下執行：沒有範圍或沒有過濾器，就沒有探測。密封失敗是附帶原因的探測失敗（`the sandbox could not be limited`，無法限制沙盒），絕非當機；doctor 與 setup 會印出相同的文字。
