# 專案檢查

**誰決定要執行什麼？** 在 Linux 上，wefton 會自動尋找測試並離線試跑。通過的測試往後每次回報都會執行。主控可以在任務中加上指令，也能調整專案檢查。你只要說明想達成的結果，無須知道測試指令。

專案的必要檢查在沙盒執行。未通過的檢查會擋下合併，除非主控依規則豁免。遇到資源上限時會保留回報，請主控處理。檢查一律在無網路下執行，即使專案本身的網路是開啟的也一樣；需要網路的測試套件會以失敗的檢查收場。

## 任務驗收（Linux）

用 `wefton task create --example` 查看完整範例。每一項要執行的指令前都要寫 `run:`。

```text
acceptance: run: grep -q hello README.md
acceptance: The greeting sounds friendly.
```

`task create` 會列出分類。第一項是指令，第二項是給審查者的文字，標示為「not checked by running」。每份工作說明可列 1 到 5 項，用換行或分號分隔。每條指令含程式名稱共 1 到 20 個詞，可用引號包住空格。主機直接傳入參數，不展開萬用字元或管線。可用專案檢查支援的工具及 `grep`、`test`、`true`、`false`、`cmp`、`diff`。複雜的檢查請寫成 `run: sh check.sh`。

在 Linux 上，`task create` 會在專案主分支試跑。原本失敗很正常，已通過則標示「was green before」。派工或 `agent ask` 建立的任務要到回報時才會執行指令。含指令的任務必須提交變更才能回報。收到回報時，主機會在該 commit 的獨立副本中執行每條指令，沿用專案檢查的沙盒、網路限制、預設時間與記憶體限制。這不耗模型額度。工作者無法更改指令。`task show` 會列出通過數、commit 和指令參數提到且已變更的檔案。若工作者修改測試，請審查者確認測試仍有效。

指令失敗時，主機會將指令、結束碼及輸出末段退回給工作者，與必要檢查和審查共用修改次數上限。驗收未通過就不能合併，也不能豁免。若缺工具、需要網路或金鑰，請讓腳本以 77 結束。主機也會辨識 126、127 及常見的連線與驗證錯誤。這些情況會通知主控，不算工作者失敗。請修正執行環境後重新回報，或另建不需金鑰的離線測試。

## 偵測

在 Linux x86_64 上，`wefton setup` 與第一次 `wefton project open` 會尋找下列檔案和本機工具。各資料夾分開檢查。例如 `page/test.sh` 和 `server/Makefile` 可以各自在自己的資料夾執行。最多搜尋四層、256 個資料夾，保留 20 項檢查。略過隱藏目錄、相依套件和建置產物。即使有其他可執行的檢查，開啟專案時仍會列出缺少的工具。

套件優先使用自己的鎖定檔。若無，工作區成員會共用最近一層上級目錄的鎖定檔。pnpm 依 `pnpm-workspace.yaml` 的 `packages` 判斷成員；沒有 `packages` 時，所有掃描到的下層套件都屬於 pnpm 工作區。Yarn 與 Bun 則依 `package.json` 的 `workspaces`。最多可指定 128 個路徑樣式，每個最多 256 位元組，包含以 `!` 開頭的排除樣式。

| 找到的項目 | 試跑方式 |
|---|---|
| `package.json` 有實際測試指令 | `npm test`，有對應鎖定檔則用 `pnpm test`、`yarn test` 或 `bun run test` |
| `test.sh` | `sh ./test.sh` |
| `Cargo.toml` | `cargo test --offline`，有 `Cargo.lock` 時加上 `--locked` |
| `go.mod` | `go test ./...` |
| `pom.xml` | 優先用 `sh ./mvnw --offline test`，沒有包裝腳本則用 `mvn --offline test` |
| Gradle 建置或設定檔 | 優先用 `sh ./gradlew --offline test`，沒有包裝腳本則用 `gradle --offline test` |
| Makefile 或 justfile 有 test 目標 | `make test` 或 `just test` |
| CMake 測試或 CTest 設定檔 | 用 CTest 建置後測試，或執行已設定的測試。沒有測試就算失敗。 |
| .NET 方案或測試專案 | `dotnet test --no-restore` |
| `composer.json` 的測試指令 | `composer test` |
| RSpec 測試或設定檔 | 有 Gemfile 時用 `bundle exec rspec`，否則用 `rspec` |
| Deno 設定檔或測試檔 | `deno test --cached-only` |
| tox、pytest 設定或 Python 測試 | `tox`、`pytest` 或 `python3 -m unittest discover`，測試在 tests 資料夾時加上 `-s tests` |

## 試跑

開啟和設定專案時不必等測試結束。執行器會在背景用主分支目前的 commit 建立獨立副本試跑，沿用回報時的離線沙盒、時間與記憶體限制。偵測到的檢查立即列為必要。試跑尚未完成時，開啟結果會顯示 `not_tried`，首次回報仍會使用完整時限執行。主分支本來就失敗、缺工具、需要網路或金鑰的檢查會改為選用，除非主控指定為必要。超過限制時仍為必要。舊版短暫試跑未完成的檢查，即使 commit 未變也會再試一次。主分支有變動時，重新開啟專案會重試失敗的檢查。

探索結果只是資訊，不是訊息：不會喚醒任何人，不會結束等候，也不會留下待辦。它只出現一次，以白話附上設定檢查的指令，分別在 `project open` 的答案（`checksHint`）、`status`（無檢查的 `checksNone` 專案與待核准的 `checksTrialPending`）以及 `task create` 的答案中。需要主控決定的已找到檢查，也在同樣位置以核准指令提出。

若沒有必要檢查，開啟專案、每次交件與合併時都會說明並列出設定方式。找不到測試時，主控可將需求寫成一到三行 `acceptance: run:` 指令。值得保留的測試也可交由第一項任務新增。若專案沒有必要檢查，任務也沒有指定指令，`task create` 會說明不執行檢查並附上設定檢查的指令，仍可開始工作。這時只能靠審查者檢視成果。`task show` 與 `review promote` 會列出該 commit 實際執行的檢查，沒執行時會說明有誰審查。

以 `wefton project checks show --project <id> --actor human:<名稱>` 查看
`checksTrial` 的結果。結果也會在第一次重新開啟專案時顯示。
本人或主控可明確將檢查列為必要：

```sh
wefton project checks require --project <id> --check <name> --actor <actor>
```

本人使用 `human:<name>`，目前的主控使用 `agent:<leader-id>`。
只有人類或主控能將檢查列為必要；工作者自己的變更永遠改不了定義。
不會出現互動式提問。即使設定已結束，試跑結果仍會顯示於 `status` 與下次開啟。

明確傳入的 `--sandbox-checks <檔案>` 是當事人自己的選擇，因此其中的
檢查會一次全部列為必要，不經過試跑。

## `--sandbox-checks` 檔案

一個 JSON 物件（至多 1 MiB），把檢查名稱對應到定義。至多 20 項檢查；
名稱須符合 `^[a-z0-9-]{1,40}$`。

```json
{
  "lint": { "argv": ["sh", "./lint.sh"] },
  "suite": {
    "argv": ["sh", "./suite.sh"],
    "wall_s": 1800,
    "cpu_s": 900,
    "memory": "4g",
    "processes": 64,
    "write": "2g"
  }
}
```

- `argv`（必填）：要執行的指令。第一個字必須是沙盒提供的可執行檔：
  各處都有 `sh`；在 Linux x86_64 上，也可使用主機已安裝的上述測試工具，包含 `python3`。拒絕使用路徑或執行程式碼的旗標（如 `-c`）。Linux x86_64 安裝 Rust 工具鏈後，檔案也可使用
  `cargo test`、`cargo clippy`、`cargo fmt`、`cargo check` 或 `cargo xtask`（`cargo-nextest` 位於 `/usr/bin` 或 `/bin` 時亦可使用 `cargo nextest`）；`cargo clippy` 與 `cargo fmt` 另需其工具鏈元件。自動偵測依同一規則提出檢查。元件二進位檔只能經由其 `cargo` 子命令執行，不可作為第一個字。拒絕訊息會指明缺少的執行檔、在何處搜尋，以及補救方式；不支援的執行檔則會列出支援的集合。專案檢查無論如何都會執行專案自己的程式碼（`sh` 腳本、`make`、`npm`、以及 `cargo test`
  的測試與建置腳本都可以啟動任何程式），所以真正的邊界是沙盒（資料夾、網路、環境），對所有檢查都相同且在此不受更動，檢查 cargo 參數只是為了捕捉錯誤，而不是防範攻擊。
- `cwd` 指定檢查使用的專案子資料夾，預設為根目錄。
- `wall_s`：時鐘秒數（預設 1800）。
- `cpu_s`：處理器秒數（預設 1800，跟隨時鐘）。
- `memory`、`write`：如 `512m`、`2g` 的容量文字（預設為專案預算）。
- `processes`：處理程序數（預設為專案預算）。

每項檢查有各自的上限；上界是專案的上限（`project limits show`），沒有
第二張表。超過預算的值會在執行處下調到預算，執行時實際生效的值會隨
執行記錄下來。當某次執行碰到上限，報告會指明是哪個上限、數字是多少、
是哪個指令，例如 `could not finish: wall clock limit 1800 s reached; raise wall_s with: wefton project checks set --project <id> --file <file> --actor <actor>`（無
法完成：時間上限 1800 秒已達；raise wall_s with: wefton project checks set --project <id> --file <file> --actor <actor>）。

取代已開啟專案的定義：

```sh
wefton project checks set --project <id> --file <file> --actor <actor>
```

只有主控或人類可以設定；變更會留下稽核記錄，自下一次檢查起生
效。查看目前的要求：

```sh
wefton project checks show --project <id>
```

如果目前的情境已選取專案，可以省略 `--project`。

## 五種結果

每次檢查執行都恰好以五種結果之一收場。每種結果擋下晉級的方式不
同，對工作者、修改次數與主控的意義也不同：

- `passed`：指令執行了且以 0 結束。什麼都不擋。工作者、回合數與主控都不受影響。
- `failed`：指令執行了但以非零結束（或死於自己的訊號）。晉級被擋下
  （`required_checks_failed`）。退回工作者修改，計入
  `review.max_rework_rounds` 的修改次數；用完最後一回合
  後任務改為被擋下。主控不會收到通知；修正是工作者的事。
- `unfinished`：是上限先攔下了執行——時鐘、處理器時間、記憶體、處
  理程序數或可寫入空間。晉級像失敗一樣被擋下
  （`required_checks_unfinished`），但不會退回工作者，也不計入修改次數：
  報告會寫明是哪個上限、數字是多少，以及調高它的確切指令（檢查自己
  的上限用 `wefton project checks set --project <id> --file <file> --actor <actor>`，
  專案預算用 `wefton project limits set ...`）。
- `unavailable`：沙盒根本沒能啟動指令（掛載失敗、缺少執行器、設定
  被拒）。晉級被擋下（`required_checks_unavailable`）；不會退回工作者，
  也不計入修改次數。主控會收到一則阻擋訊息，列出這些檢查與三條出
  路：修好沙盒或檢查後讓工作者重新回報、變更檢查，或為此任務豁免它
  們。被擋下的報告仍可接受新的報告。
- `not_run_here`：專案要求的 Cargo 目標未安裝於宿主工具鏈。前置檢查與
  回報會指明步驟並顯示 `rustup target add <triple>`。報告已完成，可繼續
  審查；收件匣與 `review verify` 會顯示晉級暫停。安裝目標後重試晉級，
  或請主控在 `review promote` 加上 `--no-check-reason "<text>"`。關卡仍
  會執行其他必要檢查，並記錄略過的檢查與主控的理由。

## 重新整理

在主分支上執行必要檢查並回報每項的結果（僅 Linux）；執行之間不保
留任何東西：

```sh
wefton project checks refresh --project <id> --check <name> --actor <actor>
```

省略 `--check <name>` 就會執行所有必要檢查。

## 回合的暫存空間

回合自己的 cargo home 住在暫存空間上。它的大小同樣來自專案的上限：
`policy.limits.cargo_home`（`project limits set cargo_home.worker=2g
cargo_home.reviewer=2g`），每個角色 256m 至 32g。專案未設定時，有保留
target 目錄的回合得 512m，沒有的得 8g。

## 重新開啟專案

對已開啟的專案執行 `project open` 永遠不會默默忽略選項：

- `--name` 若是另一個名字，會為專案改名（回答會在 `applied` 下列出）。
- `--sandbox-checks` 會被拒絕，並附上取代用的指令（`project checks
  set ...`）；`--owner-agent` 會被拒絕，並附上取得主控權的指令（`leader acquire
  ...`）；`--worktree` 與 `--evidence-dir` 在開啟時即固定，拒絕訊息會
  指明出路（把 repo 複製到新路徑再開啟）。
- 與已存值相同的旗標會靜靜確認。
