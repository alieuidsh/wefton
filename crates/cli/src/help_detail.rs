//! Detail behind `wefton help <command>`: every flag in a few
//! words, one example and the next step per route, one sentence per group.
//! Tables live here, not in the catalog, so help text never conflicts with
//! command wiring. `coverage_keeps_every_route_and_flag` fails when a catalog
//! route or flag has no entry, and `examples_name_real_commands` parses every
//! stored command back against the catalog, so help can never name a command
//! or flag that does not exist.

/// One example and the next step for a route.
#[derive(Debug, Clone, Copy)]
pub struct RouteDetail {
    /// A runnable example, starting with `wefton `.
    pub example: &'static str,
    /// What the next step does, in English.
    pub next_en: &'static str,
    /// What the next step does, in Traditional Chinese.
    pub next_zh: &'static str,
    /// The next command, starting with `wefton `.
    pub next_cmd: &'static str,
    /// Extra notes the catalog does not list as routes (setup forms, mcp notes).
    pub extra: Option<&'static str>,
}

/// A few words per flag, `en / zh`, shared by every route that takes it.
/// Value hints stay on the usage line; the blurb never repeats them.
const FLAG_BLURBS: &[(&str, &str)] = &[
    (
        "accept-unverified",
        "accept without verification / 未經驗證仍接受",
    ),
    ("action", "resource action code / 資源動作代碼"),
    ("actor", "acting principal / 執行身分"),
    (
        "after",
        "continue after this promise id / 從此承諾編號之後繼續",
    ),
    ("agent", "agent id or name / 代理編號或名稱"),
    ("agent-sid", "agent SID / 代理安全性識別碼"),
    ("all", "all, no filter / 全部，不過濾"),
    ("allow-ambiguous", "allow ambiguous matches / 允許模糊比對"),
    ("answer-file", "answers file / 答案檔"),
    ("answers-file", "answers file / 預填答案檔"),
    (
        "api",
        "request form: openai-chat|openai-responses|anthropic-messages / 請求格式：openai-chat|openai-responses|anthropic-messages",
    ),
    ("app", "app command / 應用程式命令"),
    ("replace", "replace field contents / 取代欄位內容"),
    ("append", "append to field / 追加文字"),
    ("apply-models", "apply model updates / 套用模型更新"),
    ("approve", "approve it / 批准"),
    ("area", "review area / 審查範圍"),
    ("arg", "program argument / 程式參數"),
    ("artifact", "artifact text / 產出說明"),
    ("attempt-id", "attempt id / 嘗試編號"),
    ("audit-of", "audited record ref / 稽核對象參照"),
    ("author-runtime", "author runtime / 作者執行環境"),
    ("base", "base commit oid / 基準提交編號"),
    ("base-url", "provider API address / 供應商 API 位址"),
    ("batch", "batch id / 批次編號"),
    ("batch-file", "batch input file / 批次輸入檔"),
    ("best-effort", "continue after failures / 失敗後繼續"),
    ("brief-file", "brief file / 簡報檔路徑"),
    ("brief-raw", "raw brief output / 原始簡報輸出"),
    ("bundle", "bundle path / 執行包路徑"),
    ("by", "comparison grouping / 比較分組"),
    ("byte-budget", "output byte budget / 輸出位元組預算"),
    ("check", "check name / 檢查項目"),
    ("choice", "choice id / 選擇編號"),
    ("clean", "remove unused run slices / 移除未使用的執行切片"),
    ("close", "close on PASS / 通過時結案"),
    ("code-kind", "code match kind / 程式碼比對種類"),
    ("command", "program to run / 執行程式"),
    ("confirm", "confirm prompts / 確認提示"),
    ("confirmed", "already confirmed / 已確認"),
    (
        "confirm-unsigned-runtime",
        "admit this unsigned file only / 僅核准這個未簽署的檔案",
    ),
    (
        "context",
        "continue resumes, compact shortens before resuming, fresh starts a new conversation and requests a worktree reset / continue 接續對話，compact 縮短後接續對話，fresh 開始新對話並要求重設工作樹",
    ),
    ("cost-basis", "cost basis / 成本基準"),
    ("cost-usd", "cost in USD / 成本美元"),
    ("cursor", "paging cursor / 分頁游標"),
    ("daemon", "run in background / 背景執行"),
    ("data-dir", "data directory / 資料目錄"),
    ("day-tokens", "day token limit / 每日 token 上限"),
    ("defaults", "accept defaults / 採用預設值"),
    ("deny", "deny it / 拒絕"),
    ("depends-on", "dependency task id / 相依工作編號"),
    (
        "due",
        "ISO date and time with a UTC offset, or +90m, +4h, +2d / 含 UTC 時差的 ISO 日期與時間，或 +90m、+4h、+2d",
    ),
    ("depth", "depth limit / 深度上限"),
    ("display", "display number / 顯示器編號"),
    ("disposition", "reviewed or deferred / 已審查或延後"),
    ("docs-mode", "docs search mode / 文件搜尋模式"),
    ("drop", "drop without merging / 捨棄而不合併"),
    (
        "answered",
        "accept the saved answer without changes / 接受已儲存的答案且無變更",
    ),
    ("dry-run", "preview only / 僅預覽"),
    ("effort", "reasoning effort / 推理強度"),
    ("elapsed-minutes", "elapsed minutes / 經過分鐘數"),
    ("engine", "browser engine / 瀏覽器引擎"),
    ("env", "environment variable / 環境變數"),
    ("env-sid", "environment SID / 環境安全性識別碼"),
    ("est-lines", "estimated lines / 預估行數"),
    ("evidence-dir", "evidence directory / 證據目錄"),
    ("expect-main", "expected main oid / 預期主分支編號"),
    ("example", "show brief example / 顯示簡報範例"),
    ("exclude", "exclude pattern / 排除樣式"),
    ("expect-tip", "expected tip oid / 預期頂端編號"),
    ("file", "input file / 輸入檔案"),
    ("findings-file", "findings file path / 結果檔案路徑"),
    ("fix", "repair on Windows / 在 Windows 上修復"),
    ("focus-file", "file under review / 受審檔案"),
    (
        "for",
        "role, duration or event filter / 角色、時長或事件篩選",
    ),
    ("force", "force / 強制執行"),
    ("force-full", "force full rebuild / 強制完整重建"),
    ("force-unconfirmed", "force without confirm / 強制免確認"),
    ("fresh", "fresh session / 全新工作階段"),
    ("from", "sender or start / 寄件者或起點"),
    ("full", "full-page shot / 整頁截圖"),
    ("goal", "goal text / 目標文字"),
    ("goal-id", "goal id / 目標編號"),
    ("grace", "grace duration / 寬限時間"),
    ("grace-ms", "grace milliseconds / 寬限毫秒數"),
    ("group", "group id / 群組編號"),
    (
        "group-by",
        "group by: project|agent|task|run|turn|runtime|model|day / 分組欄位：project|agent|task|run|turn|runtime|model|day",
    ),
    ("human", "human-readable output / 人類可讀輸出"),
    ("id", "id / 編號"),
    ("idle-minutes", "idle minutes / 閒置分鐘數"),
    ("if-due", "run only when due / 僅到期時執行"),
    (
        "ignore-quota",
        "person on the host only, bypass quota checks / 僅限主機上的本人略過配額檢查",
    ),
    ("import", "import path / 匯入路徑"),
    ("include", "include pattern / 納入樣式"),
    ("index-dir", "index directory / 索引目錄"),
    ("inflight-file", "in-flight file / 進行中檔案"),
    ("instructions", "instructions file / 指示檔路徑"),
    (
        "integration-ref",
        "integration ref, full refs/heads/ form / 整合參照（完整 refs/heads/ 形式）",
    ),
    ("intent", "query intent / 查詢意圖"),
    ("interactive", "interactive elements only / 僅互動元素"),
    ("interval", "poll interval seconds / 輪詢間隔秒數"),
    ("json", "JSON output / JSON 輸出"),
    ("k", "top-k hits / 前幾筆命中"),
    ("keep", "kept session name / 保留的工作階段名稱"),
    ("keep-auto-start", "keep auto-start enabled / 保留自動啟動"),
    ("keep-refs", "keep references / 保留參照"),
    ("keep-state", "keep state / 保留狀態"),
    ("key", "precheck key / 預檢鍵值"),
    ("key-file", "encryption key file / 加密金鑰檔"),
    ("kind", "which kind / 哪一種"),
    ("lang", "output language / 輸出語言"),
    ("library", "library id / 知識庫編號"),
    ("limit", "max results / 結果上限"),
    ("login-file", "login file path / 登入檔路徑"),
    ("login-not-before", "login not-before time / 登入生效時間"),
    ("login-sid", "login SID / 登入安全性識別碼"),
    ("login-volume", "login volume path / 登入磁碟區路徑"),
    ("machine", "machine-readable output / 機器可讀輸出"),
    ("main-branch", "project main branch name / 專案主分支名稱"),
    ("manifest", "manifest path / 資訊清單路徑"),
    ("max-bytes", "max bytes / 位元組上限"),
    ("max-hops", "max session hops / 最大接續次數"),
    ("max-model-turns", "max model turns / 模型回合上限"),
    (
        "mcp-surface",
        "surface: v1 (host default, leader tools) | legacy (host tests) / 介面：v1（主機預設，負責人工具）| legacy（主機測試）",
    ),
    ("members", "member commit oids / 成員提交編號"),
    ("memory", "include memory / 包含記憶"),
    ("min-confidence", "minimum confidence / 最低信心度"),
    ("mode", "which mode / 哪種模式"),
    ("model", "model name / 模型名稱"),
    ("name", "agent name / 代理名稱"),
    ("network", "network access / 網路存取"),
    ("no-apply-models", "skip model updates / 略過模型更新"),
    ("no-canary", "skip canary check / 略過金絲雀檢查"),
    ("no-check-reason", "skip reason text / 略過原因說明"),
    ("no-cross-vendor", "forbid cross-vendor / 禁止跨廠商"),
    ("no-embed", "skip embeddings / 略過嵌入向量"),
    (
        "retry-failed",
        "try failed pictures and sounds again now / 立即重試失敗的圖片與聲音",
    ),
    ("no-instructions", "skip instructions file / 略過指示檔"),
    ("no-project", "skip project / 略過專案"),
    ("no-restart", "disable auto-restart / 停用自動重啟"),
    ("note", "assignment note / 指派附註"),
    ("offline-smoke", "offline smoke test / 離線冒煙測試"),
    ("offset", "read offset / 讀取位移"),
    ("once", "run once / 僅執行一次"),
    ("only", "only this item / 僅處理此項"),
    ("operation", "setup operation / 設定作業"),
    ("out", "bundle output path / 執行包輸出路徑"),
    ("out-json", "JSON output file / JSON 輸出檔"),
    ("out-table", "table output file / 表格輸出檔"),
    ("outcome", "settled or abandoned / 已結或放棄"),
    ("output", "backup output path / 備份輸出路徑"),
    (
        "override-diversity",
        "bypass diversity rule / 略過多元性規則",
    ),
    (
        "overwrite",
        "unavailable in this release. Choose a target without a wefton folder / 此版本不支援覆寫。請選擇尚無 wefton 資料夾的目標",
    ),
    ("owner-agent", "owner agent / 擁有者代理"),
    ("owner-epoch", "owner epoch / 持有者世代"),
    ("part", "part spec / 部分規格"),
    ("path", "file path / 檔案路徑"),
    ("path-glob", "path filter glob / 路徑篩選樣式"),
    ("paused", "start paused / 以暫停啟動"),
    ("pin-sha256", "pinned binary digest / 鎖定的二進位雜湊"),
    ("plan", "plan id / 計畫編號"),
    ("plan-id", "plan id / 計畫編號"),
    ("poll-ms", "poll interval in ms / 輪詢間隔毫秒"),
    ("pool", "pool id / 資源池編號"),
    ("position", "entry position, from 1 / 項目位置，從 1 起算"),
    ("principal", "deciding principal / 裁決身分"),
    (
        "profile",
        "role: worker|engineer|reviewer|researcher|dispatcher|integrator|leader|host / 角色：worker|engineer|reviewer|researcher|dispatcher|integrator|leader|host",
    ),
    ("project", "project id / 專案編號"),
    ("project-access", "project access / 專案存取權"),
    (
        "proposed",
        "paths the project's files name / 專案檔案指名的路徑",
    ),
    ("provider", "provider name / 供應商名稱"),
    ("purpose", "query purpose / 查詢用途"),
    ("query", "search text / 搜尋文字"),
    ("quota-pct", "quota percent / 配額百分比"),
    ("rationale", "decision rationale / 裁決理由"),
    ("raw", "raw output / 原始輸出"),
    ("reason", "reason / 原因"),
    ("registry-key", "registry key / 登錄機碼"),
    ("regex", "regex search / 正則搜尋"),
    ("repo", "repository id / 倉庫編號"),
    ("repo-root", "repo root path / 倉庫根路徑"),
    ("request", "follow-up request / 後續請求"),
    ("result", "result id / 結果編號"),
    ("request-id", "idempotency key / 請求編號"),
    (
        "require-resource",
        "windows-build only in stall-zero-a builds. Omit in standard builds / 僅限 stall-zero-a 建置的 windows-build，標準版請省略",
    ),
    ("response-format", "concise or detailed / 簡潔或詳細"),
    ("rev", "commit revision / 提交版本"),
    ("review", "review mode / 審查模式"),
    ("reviewer", "reviewer id / 審查者編號"),
    ("role", "agent role / 代理角色"),
    ("root", "docs root path / 文件根目錄"),
    ("route", "route name / 路由名稱"),
    ("route-default", "use routed default / 使用路由預設"),
    (
        "run",
        "run inline, or filter by run / 在線執行，或按執行篩選",
    ),
    ("run-id", "run id / 執行編號"),
    ("runtime", "runtime id / 執行環境編號"),
    ("runtime-binary", "runtime binary path / 執行環境二進位路徑"),
    ("runtime-list-file", "runtime list file / 執行環境清單檔"),
    ("sandbox", "sandbox path / 沙盒路徑"),
    ("sandbox-checks", "sandbox checks path / 沙盒檢查路徑"),
    ("scope", "limit scope / 限定範圍"),
    ("secret-key-file", "secret key file / 機密金鑰檔"),
    ("seat", "seat only, queue no turn / 僅就座，不排入回合"),
    ("session", "session id / 工作階段編號"),
    ("since", "start point / 起始點"),
    ("show-skipped", "list skipped file names / 列出略過的檔名"),
    ("source", "code or docs / 程式碼或文件"),
    ("source-id", "wiki source id / 維基來源編號"),
    ("space", "space id / 空間編號"),
    ("strict", "strict accounting / 嚴格結算"),
    ("structured", "structured output / 結構化輸出"),
    ("summary", "summary / 摘要"),
    ("target", "setup target / 設定目標"),
    ("task", "task id / 任務編號"),
    ("task-id", "task id / 任務編號"),
    ("task-set", "task set file / 任務集檔案"),
    ("task-text", "task brief text / 任務簡報文字"),
    ("task-title", "first task title / 首件任務標題"),
    ("text", "memory text / 記憶文字"),
    ("throughput-minimum", "minimum completions / 最低完成數"),
    ("throughput-window-minutes", "window minutes / 區間分鐘數"),
    ("tier", "difficulty tier / 難度層級"),
    ("timeout", "timeout seconds / 逾時秒數"),
    ("timeout-min", "timeout minutes / 逾時分鐘"),
    ("tip", "tip oid / 頂端編號"),
    ("to", "target or range end / 目標或範圍終點"),
    ("tool", "tool name / 工具名稱"),
    ("top", "top match count / 配對前幾名"),
    ("topic", "wiki topic / 維基主題"),
    ("transport", "server transport / 伺服器傳輸方式"),
    (
        "ttl",
        "lock lifetime in seconds, default 900 / 鎖定存活秒數，預設 900",
    ),
    ("turn-tokens", "turn token limit / 每回合 token 上限"),
    ("unit", "code or spec scope / 程式碼或規格範圍"),
    (
        "unverified-updates",
        "unverified updates ask or auto / 未驗證更新詢問或自動接受",
    ),
    ("url", "server address / 伺服器位址"),
    ("usage-records", "usage records file / 用量紀錄檔"),
    ("variant", "runtime variant / 執行環境變體"),
    ("verdict", "verdict / 判定"),
    ("version", "version number / 版本編號"),
    ("wait", "wait seconds / 等待秒數"),
    ("wall-seconds", "elapsed wall seconds / 經過秒數"),
    ("waive-review", "waive review note / 免審查說明"),
    ("wiki-id", "wiki id / 維基編號"),
    (
        "without-work",
        "move without the old seat's work / 不攜帶舊席位工作即移交",
    ),
    ("work", "work reference / 工作參照"),
    ("worktree", "worktree path / 工作樹路徑"),
    ("write", "allow writes / 允許寫入"),
    ("yes", "confirm removal / 確認移除"),
    ("zone", "time zone / 時區"),
];

/// A few words per flag, `en / zh`.
pub fn flag_blurb(flag: &str) -> Option<&'static str> {
    FLAG_BLURBS
        .iter()
        .find(|(name, _)| *name == flag)
        .map(|(_, blurb)| *blurb)
}

/// One example and the next step per route. Every stored command parses
/// back against the catalog (`examples_name_real_commands`), so help text
/// can never suggest a phantom.
const ROUTE_DETAILS: &[(&str, RouteDetail)] = &[
    (
        "agent ask",
        RouteDetail {
            example: "wefton agent ask --project demo --actor human:you --agent worker-1 --task task-7 --run",
            next_en: "Wait for the answer",
            next_zh: "等待回覆",
            next_cmd: "wefton wait --project demo --actor human:you --timeout 540",
            extra: None,
        },
    ),
    (
        "agent list",
        RouteDetail {
            example: "wefton agent list --project demo --json",
            next_en: "Resume a paused seat",
            next_zh: "恢復暫停的席位",
            next_cmd: "wefton agent resume --project demo --actor human:you worker-1",
            extra: None,
        },
    ),
    (
        "agent resume",
        RouteDetail {
            example: "wefton agent resume --project demo --actor human:you worker-1",
            next_en: "Ask the resumed agent",
            next_zh: "向恢復的代理提問",
            next_cmd: "wefton agent ask --project demo --actor human:you --agent worker-1 --task task-7",
            extra: None,
        },
    ),
    (
        "agent retire",
        RouteDetail {
            example: "wefton agent retire --project demo --actor human:you worker-1 --keep-refs",
            next_en: "Spawn a replacement",
            next_zh: "產生替代代理",
            next_cmd: "wefton agent spawn --project demo --actor human:you --name worker-2 --task-title \"take over\" --task-text \"take over open work\"",
            extra: None,
        },
    ),
    (
        "agent set-model",
        RouteDetail {
            example: "wefton agent set-model --project demo --actor human:you worker-1 --model muse-spark-1.3 --effort high",
            next_en: "Ask under the new model",
            next_zh: "以新模型提問",
            next_cmd: "wefton agent ask --project demo --actor human:you --agent worker-1 --task task-7 --run",
            extra: None,
        },
    ),
    (
        "agent spawn",
        RouteDetail {
            example: "wefton agent spawn --project demo --actor human:you --name worker-1 --task-title \"fix login\" --task-text \"fix the login bug\"",
            next_en: "Brief the new agent",
            next_zh: "向新代理交辦",
            next_cmd: "wefton agent ask --project demo --actor human:you --agent worker-1 --task task-7",
            extra: None,
        },
    ),
    (
        "api-route check",
        RouteDetail {
            example: "wefton api-route check --provider groq --project demo --actor human:you",
            next_en: "Add the checked provider to a route",
            next_zh: "將檢查通過的供應商加入路由",
            next_cmd: "wefton api-route route-add --route fast --provider groq --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "api-route list",
        RouteDetail {
            example: "wefton api-route list --json",
            next_en: "Check a stored key",
            next_zh: "檢查已儲存的金鑰",
            next_cmd: "wefton api-route check --provider groq --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "api-route remove",
        RouteDetail {
            example: "wefton api-route remove --provider groq --project demo --actor human:you",
            next_en: "List what is left",
            next_zh: "列出剩餘路由",
            next_cmd: "wefton api-route list",
            extra: None,
        },
    ),
    (
        "api-route route-add",
        RouteDetail {
            example: "wefton api-route route-add --route fast --provider groq --project demo --actor human:you",
            next_en: "Cap the route's use",
            next_zh: "限制路由用量",
            next_cmd: "wefton api-route route-limits --route fast --day-tokens 100000 --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "api-route route-limits",
        RouteDetail {
            example: "wefton api-route route-limits --route fast --day-tokens 100000 --turn-tokens 20000 --project demo --actor human:you",
            next_en: "List routes and their limits",
            next_zh: "列出路由與上限",
            next_cmd: "wefton api-route list",
            extra: None,
        },
    ),
    (
        "api-route route-order",
        RouteDetail {
            example: "wefton api-route route-order --route fast --provider groq --position 1 --project demo --actor human:you",
            next_en: "List the new order",
            next_zh: "列出新順序",
            next_cmd: "wefton api-route list",
            extra: None,
        },
    ),
    (
        "api-route route-remove",
        RouteDetail {
            example: "wefton api-route route-remove --route fast --provider groq --project demo --actor human:you",
            next_en: "List what is left",
            next_zh: "列出剩餘項目",
            next_cmd: "wefton api-route list",
            extra: None,
        },
    ),
    (
        "api-route set",
        RouteDetail {
            example: "wefton api-route set --provider groq --actor human:you",
            next_en: "Check the stored key",
            next_zh: "檢查已儲存的金鑰",
            next_cmd: "wefton api-route check --provider groq --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "backup create",
        RouteDetail {
            example: "wefton backup create --output /tmp/demo-backup --key-file /tmp/demo.key",
            next_en: "Restore elsewhere to verify",
            next_zh: "還原到他處以驗證",
            next_cmd: "wefton backup restore /tmp/demo-backup --data-dir /tmp/demo-check --key-file /tmp/demo.key",
            extra: None,
        },
    ),
    (
        "backup verify",
        RouteDetail {
            example: "wefton backup verify /tmp/demo-backup --key-file /tmp/demo.key",
            next_en: "Restore the verified backup",
            next_zh: "還原已驗證的備份",
            next_cmd: "wefton backup restore /tmp/demo-backup --data-dir /tmp/demo-data --key-file /tmp/demo.key",
            extra: None,
        },
    ),
    (
        "backup restore",
        RouteDetail {
            example: "wefton backup restore /tmp/demo-backup --data-dir /tmp/demo-data --key-file /tmp/demo.key",
            next_en: "Check the restored directory",
            next_zh: "檢查還原後的目錄",
            next_cmd: "wefton doctor --data-dir /tmp/demo-data",
            extra: None,
        },
    ),
    (
        "batch",
        RouteDetail {
            example: "wefton batch -",
            next_en: "Use a saved list, continuing after failures",
            next_zh: "使用已儲存的清單，失敗後繼續",
            next_cmd: "wefton batch --file ops.jsonl --best-effort",
            extra: Some(
                r#"One command per line. Quotes and # comments work. No pipes or shell variables. / 每行一個指令，可用引號及 # 註解，不支援管線或殼層變數。
  wefton batch - <<'END'
version
status
END
  wefton batch - <<'END'
task create --brief-file 'my brief.md'
task show @1.taskId
END
  @1.taskId uses line 1's JSON field. JSON Lines also work, e.g. {"cmd":["version"]}. / @1.taskId 引用第 1 行的 JSON 欄位，也可用 JSON Lines。
  By default, a saved failure stops replay at the same line. Check what ran. Use a new batch --request-id for the remaining work and replace references to earlier lines with their values. / 預設模式下，重播會在已記錄的失敗行再次停止。請先確認已執行的操作，再用新的批次 --request-id 執行剩餘工作，並將對先前行的引用換成實際值。"#,
            ),
        },
    ),
    (
        "browser act",
        RouteDetail {
            example: "wefton browser act --project demo --actor human:you e3 click",
            next_en: "Re-snapshot after acting",
            next_zh: "操作後重新快照",
            next_cmd: "wefton browser snap --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "browser batch",
        RouteDetail {
            example: "wefton browser batch -",
            next_en: "Use references from the returned page",
            next_zh: "使用回傳頁面的元素編號",
            next_cmd: "wefton browser snap",
            extra: Some(
                "Use the last look or start with open <url>. A changed reference stops the list and shows the current page. / 沿用上次快照，或先用 open <url>。元素編號失效時會停止並顯示目前頁面。\n  wefton browser batch - <<'END'\nact e1 fill 'Mia Kent'\nact e2 select West\nact e3 click\nEND",
            ),
        },
    ),
    (
        "browser close",
        RouteDetail {
            example: "wefton browser close --project demo --actor human:you",
            next_en: "Open a new page",
            next_zh: "開啟新頁面",
            next_cmd: "wefton browser open --project demo --actor human:you https://example.com",
            extra: None,
        },
    ),
    (
        "browser find",
        RouteDetail {
            example: "wefton browser find --project demo --actor human:you \"Sign in\"",
            next_en: "Click the matched element",
            next_zh: "點擊符合的元素",
            next_cmd: "wefton browser act --project demo --actor human:you e3 click",
            extra: None,
        },
    ),
    (
        "browser open",
        RouteDetail {
            example: "wefton browser open --project demo --actor human:you https://example.com",
            next_en: "Snapshot the page",
            next_zh: "快照頁面",
            next_cmd: "wefton browser snap --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "browser shot",
        RouteDetail {
            example: "wefton browser shot --project demo --actor human:you --full",
            next_en: "Close the session",
            next_zh: "關閉工作階段",
            next_cmd: "wefton browser close --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "browser snap",
        RouteDetail {
            example: "wefton browser snap --project demo --actor human:you --all",
            next_en: "Find text on the page",
            next_zh: "在頁面中尋找文字",
            next_cmd: "wefton browser find --project demo --actor human:you \"Sign in\"",
            extra: None,
        },
    ),
    (
        "context clear",
        RouteDetail {
            example: "wefton context clear --agent worker-1",
            next_en: "Confirm the policy is gone",
            next_zh: "確認政策已清除",
            next_cmd: "wefton context show --agent worker-1",
            extra: None,
        },
    ),
    (
        "context set",
        RouteDetail {
            example: "wefton context set --agent worker-1 --context fresh",
            next_en: "Show the assembled context",
            next_zh: "顯示組裝後的上下文",
            next_cmd: "wefton context show --agent worker-1",
            extra: None,
        },
    ),
    (
        "context show",
        RouteDetail {
            example: "wefton context show --project demo --actor human:you --agent worker-1 --memory",
            next_en: "Store a fresh policy",
            next_zh: "儲存全新政策",
            next_cmd: "wefton context set --agent worker-1 --context fresh",
            extra: None,
        },
    ),
    (
        "desktop act",
        RouteDetail {
            example: "wefton desktop act e1@4 type \"hello world\"",
            next_en: "Take a screenshot",
            next_zh: "擷取螢幕畫面",
            next_cmd: "wefton desktop shot --out /tmp/shot.png",
            extra: Some(
                "Use e2, e2@4, 40,60 or the front window. Actions include click, double-click, right-click, drag to, scroll, type, key (press), set, select and menu. Each reply includes changes and a picture. / 可用參照、座標或前景視窗。每次回覆都有變更與截圖。",
            ),
        },
    ),
    (
        "desktop batch",
        RouteDetail {
            example: "wefton desktop batch -",
            next_en: "Inspect the controls",
            next_zh: "查看控制項",
            next_cmd: "wefton desktop tree",
            extra: Some(
                "One action per line, for example key ctrl+s, then wait 'Save as'. Stops on failure or no change, except for confirmed toggle clicks. Resume at the reported line. / 每行一個動作，失敗或無變化即停止，已確認的切換按鈕除外。請從提示行繼續。",
            ),
        },
    ),
    (
        "desktop find",
        RouteDetail {
            example: "wefton desktop find \"calc.exe\"",
            next_en: "Show the element tree",
            next_zh: "顯示元素樹",
            next_cmd: "wefton desktop tree",
            extra: None,
        },
    ),
    (
        "desktop shot",
        RouteDetail {
            example: "wefton desktop shot --out /tmp/shot.png",
            next_en: "Stop the session",
            next_zh: "停止工作階段",
            next_cmd: "wefton desktop stop",
            extra: Some(
                "Use --area x,y,w,h for an enlarged crop in full-screen coordinates. The default is PNG. Choose an .xwd path for the native X11 format. / 預設為 PNG。使用 .xwd 副檔名可儲存原生 X11 格式。",
            ),
        },
    ),
    (
        "desktop start",
        RouteDetail {
            example: "wefton desktop start --app xcalc",
            next_en: "Show the element tree",
            next_zh: "顯示元素樹",
            next_cmd: "wefton desktop tree",
            extra: None,
        },
    ),
    (
        "desktop stop",
        RouteDetail {
            example: "wefton desktop stop",
            next_en: "Start a new session",
            next_zh: "啟動新的工作階段",
            next_cmd: "wefton desktop start",
            extra: None,
        },
    ),
    (
        "desktop tree",
        RouteDetail {
            example: "wefton desktop tree",
            next_en: "Find an element",
            next_zh: "尋找元素",
            next_cmd: "wefton desktop find \"calc.exe\"",
            extra: None,
        },
    ),
    (
        "dispatch check",
        RouteDetail {
            example: "wefton dispatch check --project demo --actor human:you --tier T1 --elapsed-minutes 20",
            next_en: "Plan the next goal",
            next_zh: "規劃下一個目標",
            next_cmd: "wefton dispatch plan --project demo --actor human:you --task task-7",
            extra: None,
        },
    ),
    (
        "dispatch launch",
        RouteDetail {
            example: "wefton dispatch launch --project demo --actor human:you --plan p1 --role worker",
            next_en: "Record the attempt outcome",
            next_zh: "記錄嘗試結果",
            next_cmd: "wefton dispatch record --project demo --actor human:you --goal-id g1 --task-id t1 --attempt-id a1 --runtime codex --model muse-spark-1.3 --tier T1 --wall-seconds 120 --verdict PASS",
            extra: None,
        },
    ),
    (
        "dispatch plan",
        RouteDetail {
            example: "wefton dispatch plan --project demo --actor human:you --task task-7 --tier T2 --est-lines 400",
            next_en: "Show the saved plan",
            next_zh: "顯示儲存的計畫",
            next_cmd: "wefton dispatch show --plan p1",
            extra: None,
        },
    ),
    (
        "dispatch record",
        RouteDetail {
            example: "wefton dispatch record --project demo --actor human:you --goal-id g1 --task-id t1 --attempt-id a1 --runtime codex --model muse-spark-1.3 --tier T1 --wall-seconds 120 --verdict PASS",
            next_en: "Review aggregate telemetry",
            next_zh: "檢視彙總遙測",
            next_cmd: "wefton dispatch telemetry --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "dispatch show",
        RouteDetail {
            example: "wefton dispatch show --plan p1",
            next_en: "Launch a worker for the plan",
            next_zh: "為計畫啟動工作者",
            next_cmd: "wefton dispatch launch --project demo --actor human:you --plan p1 --role worker",
            extra: None,
        },
    ),
    (
        "dispatch telemetry",
        RouteDetail {
            example: "wefton dispatch telemetry --project demo --actor human:you --idle-minutes 10",
            next_en: "Check the tier deadline",
            next_zh: "檢查層級期限",
            next_cmd: "wefton dispatch check --project demo --actor human:you --tier T1 --elapsed-minutes 20",
            extra: None,
        },
    ),
    (
        "doctor",
        RouteDetail {
            example: "wefton doctor --no-canary",
            next_en: "Back up the healthy directory",
            next_zh: "備份健康的目錄",
            next_cmd: "wefton backup create --output /tmp/demo-backup --key-file /tmp/demo.key",
            extra: None,
        },
    ),
    (
        "find callees",
        RouteDetail {
            example: "wefton find callees --repo demo handle_login",
            next_en: "Check the impact range",
            next_zh: "查詢影響範圍",
            next_cmd: "wefton find impact --repo demo handle_login",
            extra: None,
        },
    ),
    (
        "find callers",
        RouteDetail {
            example: "wefton find callers --repo demo handle_login",
            next_en: "List what it calls",
            next_zh: "列出其呼叫對象",
            next_cmd: "wefton find callees --repo demo handle_login",
            extra: None,
        },
    ),
    (
        "find files",
        RouteDetail {
            example: "wefton find files --repo demo \"src/*.rs\"",
            next_en: "Outline one file",
            next_zh: "列出檔案大綱",
            next_cmd: "wefton find outline --repo demo src/main.rs",
            extra: None,
        },
    ),
    (
        "find impact",
        RouteDetail {
            example: "wefton find impact --repo demo handle_login",
            next_en: "Search surrounding text",
            next_zh: "搜尋周邊文字",
            next_cmd: "wefton find text --repo demo \"login\"",
            extra: None,
        },
    ),
    (
        "find outline",
        RouteDetail {
            example: "wefton find outline --repo demo src/main.rs",
            next_en: "Check index freshness",
            next_zh: "檢查索引新鮮度",
            next_cmd: "wefton index status --repo demo",
            extra: None,
        },
    ),
    (
        "find refs",
        RouteDetail {
            example: "wefton find refs --repo demo handle_login",
            next_en: "Find its callers",
            next_zh: "查詢其呼叫者",
            next_cmd: "wefton find callers --repo demo handle_login",
            extra: None,
        },
    ),
    (
        "find related",
        RouteDetail {
            example: "wefton find related --repo demo \"login error\"",
            next_en: "List matching files",
            next_zh: "列出符合的檔案",
            next_cmd: "wefton find files --repo demo \"src/*.rs\"",
            extra: None,
        },
    ),
    (
        "find symbol",
        RouteDetail {
            example: "wefton find symbol --repo demo handle_login",
            next_en: "Find its references",
            next_zh: "查詢其參照",
            next_cmd: "wefton find refs --repo demo handle_login",
            extra: None,
        },
    ),
    (
        "find text",
        RouteDetail {
            example: "wefton find text --repo demo \"TODO\"",
            next_en: "Rank related code",
            next_zh: "排序相關程式碼",
            next_cmd: "wefton find related --repo demo \"login error\"",
            extra: None,
        },
    ),
    (
        "home open",
        RouteDetail {
            example: "wefton home open --project demo --actor human:you ~/shared",
            next_en: "List opened paths",
            next_zh: "列出已開放路徑",
            next_cmd: "wefton home list --project demo",
            extra: None,
        },
    ),
    (
        "home close",
        RouteDetail {
            example: "wefton home close --project demo --actor human:you ~/shared",
            next_en: "List opened paths",
            next_zh: "列出已開放路徑",
            next_cmd: "wefton home list --project demo",
            extra: None,
        },
    ),
    (
        "home list",
        RouteDetail {
            example: "wefton home list --project demo",
            next_en: "Open another path",
            next_zh: "再開放一路徑",
            next_cmd: "wefton home open --project demo --actor human:you ~/shared",
            extra: None,
        },
    ),
    (
        "index build",
        RouteDetail {
            example: "wefton index build --repo demo --repo-root /srv/demo",
            next_en: "Show index status",
            next_zh: "顯示索引狀態",
            next_cmd: "wefton index status --repo demo",
            extra: None,
        },
    ),
    (
        "index experiment",
        RouteDetail {
            example: "wefton index experiment --task-set tasks.json --out-json out.json --out-table out.md",
            next_en: "Show index status",
            next_zh: "顯示索引狀態",
            next_cmd: "wefton index status --repo demo",
            extra: None,
        },
    ),
    (
        "index prune",
        RouteDetail {
            example: "wefton index prune --repo demo",
            next_en: "Show index status",
            next_zh: "顯示索引狀態",
            next_cmd: "wefton index status --repo demo",
            extra: None,
        },
    ),
    (
        "index status",
        RouteDetail {
            example: "wefton index status --repo demo",
            next_en: "Verify index integrity",
            next_zh: "驗證索引完整性",
            next_cmd: "wefton index verify --repo demo",
            extra: None,
        },
    ),
    (
        "index verify",
        RouteDetail {
            example: "wefton index verify --repo demo",
            next_en: "Prune expired generations",
            next_zh: "清理逾期世代",
            next_cmd: "wefton index prune --repo demo",
            extra: None,
        },
    ),
    (
        "index-status",
        RouteDetail {
            example: "wefton index-status --repo demo",
            next_en: "Drill into the code index",
            next_zh: "細查程式碼索引",
            next_cmd: "wefton index status --repo demo",
            extra: None,
        },
    ),
    (
        "inbox",
        RouteDetail {
            example: "wefton inbox --project demo --actor human:you",
            next_en: "Answer a waiting worker",
            next_zh: "回覆等待中的工作者",
            next_cmd: "wefton message send worker-1 \"hold the deploy\" --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "leader acquire",
        RouteDetail {
            example: "wefton leader acquire --project demo --actor human:you --ttl 300",
            next_en: "Check the lock state",
            next_zh: "查看鎖定狀態",
            next_cmd: "wefton leader status --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "leader release",
        RouteDetail {
            example: "wefton leader release --project demo --actor human:you",
            next_en: "Check the lock state",
            next_zh: "查看鎖定狀態",
            next_cmd: "wefton leader status --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "leader renew",
        RouteDetail {
            example: "wefton leader renew --project demo --actor human:you --ttl 300",
            next_en: "Check the lock state",
            next_zh: "查看鎖定狀態",
            next_cmd: "wefton leader status --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "leader status",
        RouteDetail {
            example: "wefton leader status --project demo --actor human:you",
            next_en: "Take the free lock",
            next_zh: "取得閒置鎖定",
            next_cmd: "wefton leader acquire --project demo --actor human:you --ttl 300",
            extra: None,
        },
    ),
    (
        "leader transfer",
        RouteDetail {
            example: "wefton leader transfer --project demo --actor human:you --to leader-2 --force",
            next_en: "Check the lock state",
            next_zh: "查看鎖定狀態",
            next_cmd: "wefton leader status --project demo --actor human:you",
            extra: Some(
                "Choose an active leader or a worker without a worktree in this project. With only one leader and no eligible successor, an operator can use leader release --force and then leader acquire. / 請選擇本專案仍在職的組長或沒有工作樹的工作者。若只有一位組長且無合適的接任者，操作員可先用 leader release --force 釋放，再用 leader acquire 取得領導權。",
            ),
        },
    ),
    (
        "library add",
        RouteDetail {
            example: "wefton library add --root docs --project demo",
            next_en: "Build the index",
            next_zh: "建立索引",
            next_cmd: "wefton library index docs --project demo",
            extra: None,
        },
    ),
    (
        "library find",
        RouteDetail {
            example: "wefton library find \"deploy checklist\" --project demo --limit 5",
            next_en: "Check the library state",
            next_zh: "查看知識庫狀態",
            next_cmd: "wefton library status --project demo",
            extra: None,
        },
    ),
    (
        "library index",
        RouteDetail {
            example: "wefton library index docs --project demo",
            next_en: "Search the fresh index",
            next_zh: "搜尋剛建好的索引",
            next_cmd: "wefton library find \"deploy checklist\" --project demo",
            extra: None,
        },
    ),
    (
        "library list",
        RouteDetail {
            example: "wefton library list --project demo",
            next_en: "Check one library",
            next_zh: "查看單一知識庫",
            next_cmd: "wefton library status docs --project demo",
            extra: None,
        },
    ),
    (
        "library remove",
        RouteDetail {
            example: "wefton library remove docs --project demo",
            next_en: "List what remains",
            next_zh: "列出剩餘知識庫",
            next_cmd: "wefton library list --project demo",
            extra: None,
        },
    ),
    (
        "library status",
        RouteDetail {
            example: "wefton library status docs --project demo",
            next_en: "Rebuild a stale index",
            next_zh: "重建過期索引",
            next_cmd: "wefton library index docs --project demo",
            extra: None,
        },
    ),
    (
        "library wiki",
        RouteDetail {
            example: "wefton library wiki status --project demo",
            next_en: "Search the wiki",
            next_zh: "搜尋維基",
            next_cmd: "wefton library wiki find --project demo --query \"deploy checklist\"",
            extra: None,
        },
    ),
    (
        "login codex",
        RouteDetail {
            example: "wefton login codex",
            next_en: "Show who is signed in",
            next_zh: "查看登入狀態",
            next_cmd: "wefton login status",
            extra: None,
        },
    ),
    (
        "login muse",
        RouteDetail {
            example: "wefton login muse",
            next_en: "Show who is signed in",
            next_zh: "查看登入狀態",
            next_cmd: "wefton login status",
            extra: None,
        },
    ),
    (
        "login grok",
        RouteDetail {
            example: "wefton login grok",
            next_en: "Show who is signed in",
            next_zh: "查看登入狀態",
            next_cmd: "wefton login status",
            extra: None,
        },
    ),
    (
        "login copilot",
        RouteDetail {
            example: "wefton login copilot",
            next_en: "Show who is signed in",
            next_zh: "查看登入狀態",
            next_cmd: "wefton login status",
            extra: None,
        },
    ),
    (
        "login agy",
        RouteDetail {
            example: "wefton login agy",
            next_en: "Show who is signed in",
            next_zh: "查看登入狀態",
            next_cmd: "wefton login status",
            extra: None,
        },
    ),
    (
        "login logout codex",
        RouteDetail {
            example: "wefton login logout codex",
            next_en: "Show who is signed in",
            next_zh: "查看登入狀態",
            next_cmd: "wefton login status",
            extra: None,
        },
    ),
    (
        "login logout muse",
        RouteDetail {
            example: "wefton login logout muse",
            next_en: "Show who is signed in",
            next_zh: "查看登入狀態",
            next_cmd: "wefton login status",
            extra: None,
        },
    ),
    (
        "login logout grok",
        RouteDetail {
            example: "wefton login logout grok",
            next_en: "Show who is signed in",
            next_zh: "查看登入狀態",
            next_cmd: "wefton login status",
            extra: None,
        },
    ),
    (
        "login logout copilot",
        RouteDetail {
            example: "wefton login logout copilot",
            next_en: "Show who is signed in",
            next_zh: "查看登入狀態",
            next_cmd: "wefton login status",
            extra: None,
        },
    ),
    (
        "login logout agy",
        RouteDetail {
            example: "wefton login logout agy",
            next_en: "Show who is signed in",
            next_zh: "查看登入狀態",
            next_cmd: "wefton login status",
            extra: None,
        },
    ),
    (
        "login revoke codex",
        RouteDetail {
            example: "wefton login revoke codex",
            next_en: "Show who is signed in",
            next_zh: "查看登入狀態",
            next_cmd: "wefton login status",
            extra: None,
        },
    ),
    (
        "login status",
        RouteDetail {
            example: "wefton login status",
            next_en: "Sign in to Muse",
            next_zh: "登入 Muse",
            next_cmd: "wefton login muse",
            extra: None,
        },
    ),
    (
        "maintenance",
        RouteDetail {
            example: "wefton maintenance --project demo --actor human:you --if-due",
            next_en: "Preview without changing",
            next_zh: "預覽而不變更",
            next_cmd: "wefton maintenance --project demo --actor human:you --dry-run",
            extra: Some(
                "--force also removes retired worktrees with uncommitted changes, after keeping them under refs/wefton/kept/ in the project repository; the report and the audit record name the kept ref / --force 也會移除有未提交變更的退役工作樹，但會先將其保存在專案儲存庫的 refs/wefton/kept/ 下；報告與稽核紀錄會列出保存的參照",
            ),
        },
    ),
    (
        "message send",
        RouteDetail {
            example: "wefton message send worker-1 \"hold the deploy\" --project demo --actor human:you",
            next_en: "Withdraw a mis-sent note",
            next_zh: "撤回誤傳訊息",
            next_cmd: "wefton message withdraw msg-001 --actor human:you",
            extra: None,
        },
    ),
    (
        "message show",
        RouteDetail {
            example: "wefton message show msg-001 --project demo --actor human:you",
            next_en: "Return to the inbox",
            next_zh: "回到收件匣",
            next_cmd: "wefton inbox --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "message retry",
        RouteDetail {
            example: "wefton message retry msg-001 --actor human:you",
            next_en: "Withdraw if still wrong",
            next_zh: "仍有誤則撤回",
            next_cmd: "wefton message withdraw msg-001 --actor human:you",
            extra: None,
        },
    ),
    (
        "message resend",
        RouteDetail {
            example: "wefton message resend --id msg-001 --project demo --actor human:you",
            next_en: "Check the new message",
            next_zh: "查看新的訊息",
            next_cmd: "wefton inbox --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "message settle",
        RouteDetail {
            example: "wefton message settle msg-001 --outcome done --actor human:you",
            next_en: "Check remaining work",
            next_zh: "查看尚未完成的工作",
            next_cmd: "wefton runner status --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "message withdraw",
        RouteDetail {
            example: "wefton message withdraw msg-001 --actor human:you",
            next_en: "Send a corrected note",
            next_zh: "改傳正確訊息",
            next_cmd: "wefton message send worker-1 \"hold the deploy\" --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "models list",
        RouteDetail {
            example: "wefton models list --runtime Muse",
            next_en: "Put one on an agent",
            next_zh: "為代理設定模型",
            next_cmd: "wefton agent set-model --project demo --actor human:you worker-1 --model muse-spark-1.3 --effort high",
            extra: None,
        },
    ),
    (
        "optimize",
        RouteDetail {
            example: "wefton optimize report --project demo --by model",
            next_en: "Check optimizer advice (paired tests are inactive)",
            next_zh: "查看最佳化建議（成對測試尚未啟用）",
            next_cmd: "wefton optimize status --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "optimize report",
        RouteDetail {
            example: "wefton optimize report --project demo --by model --since 2026-12-25",
            next_en: "Compare reasoning effort",
            next_zh: "比較推理強度",
            next_cmd: "wefton optimize report --project demo --by effort",
            extra: None,
        },
    ),
    (
        "outline",
        RouteDetail {
            example: "wefton outline src/main.rs --repo demo",
            next_en: "Outline more files",
            next_zh: "列出更多檔案",
            next_cmd: "wefton outline src/main.rs src/lib.rs --repo demo",
            extra: None,
        },
    ),
    (
        "project checks refresh",
        RouteDetail {
            example: "wefton project checks refresh --project demo --actor human:you",
            next_en: "Show the required checks",
            next_zh: "顯示必要檢查",
            next_cmd: "wefton project checks show --project demo",
            extra: None,
        },
    ),
    (
        "project checks require",
        RouteDetail {
            example: "wefton project checks require --project demo --actor human:you --check lint",
            next_en: "Show the required checks",
            next_zh: "顯示必要檢查",
            next_cmd: "wefton project checks show --project demo",
            extra: None,
        },
    ),
    (
        "project checks set",
        RouteDetail {
            example: "wefton project checks set --project demo --actor human:you --file checks.json",
            next_en: "Show the required checks",
            next_zh: "顯示必要檢查",
            next_cmd: "wefton project checks show --project demo",
            extra: None,
        },
    ),
    (
        "project checks show",
        RouteDetail {
            example: "wefton project checks show --project demo",
            next_en: "Run the required checks on main",
            next_zh: "在主分支上執行必要檢查",
            next_cmd: "wefton project checks refresh --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "project limits set",
        RouteDetail {
            example: "wefton project limits set runner.memory_floor_mb=1024 --project demo --actor human:you",
            next_en: "Show the limits",
            next_zh: "顯示專案限制",
            next_cmd: "wefton project limits show --project demo",
            extra: None,
        },
    ),
    (
        "project limits show",
        RouteDetail {
            example: "wefton project limits show --project demo",
            next_en: "Raise the memory floor",
            next_zh: "調高記憶體下限",
            next_cmd: "wefton project limits set runner.memory_floor_mb=1024 --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "project limits spaces",
        RouteDetail {
            example: "wefton project limits spaces --project demo",
            next_en: "Show the project limits",
            next_zh: "顯示專案限制",
            next_cmd: "wefton project limits show --project demo",
            extra: None,
        },
    ),
    (
        "project memory add",
        RouteDetail {
            example: "wefton project memory add \"uses pnpm\" --project demo",
            next_en: "List project memory",
            next_zh: "列出專案記憶",
            next_cmd: "wefton project memory list --project demo",
            extra: None,
        },
    ),
    (
        "project memory list",
        RouteDetail {
            example: "wefton project memory list --project demo",
            next_en: "Add one more note",
            next_zh: "再新增一筆",
            next_cmd: "wefton project memory add \"uses pnpm\" --project demo",
            extra: None,
        },
    ),
    (
        "project memory remove",
        RouteDetail {
            example: "wefton project memory remove mem-001 --project demo",
            next_en: "List what remains",
            next_zh: "列出剩餘記憶",
            next_cmd: "wefton project memory list --project demo",
            extra: None,
        },
    ),
    (
        "project open",
        RouteDetail {
            example: "wefton project open --actor human:ann --name demo --repo /srv/demo",
            next_en: "Show the limits",
            next_zh: "顯示專案限制",
            next_cmd: "wefton project limits show --project demo",
            extra: None,
        },
    ),
    (
        "project set-main-branch",
        RouteDetail {
            example: "wefton project set-main-branch master --project demo --actor human:you",
            next_en: "Run the required checks on the main branch",
            next_zh: "在主分支上執行必要檢查",
            next_cmd: "wefton project checks refresh --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "project move",
        RouteDetail {
            example: "wefton project move --project demo --repo /srv/demo-new --actor human:you",
            next_en: "Show the project's required checks",
            next_zh: "顯示專案的必要檢查",
            next_cmd: "wefton project checks show --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "promise add",
        RouteDetail {
            example: "wefton promise add \"Send the hand-over notes\" --due +4h --project demo --actor human:you",
            next_en: "List the project’s promises",
            next_zh: "列出專案的承諾",
            next_cmd: "wefton promise list --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "promise list",
        RouteDetail {
            example: "wefton promise list --project demo --actor human:you",
            next_en: "Mark a promise done",
            next_zh: "將承諾標記為已完成",
            next_cmd: "wefton promise done promise_example --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "promise done",
        RouteDetail {
            example: "wefton promise done promise_example --project demo --actor human:you",
            next_en: "List the project’s promises",
            next_zh: "列出專案的承諾",
            next_cmd: "wefton promise list --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "red-list add",
        RouteDetail {
            example: "wefton red-list add \"**/secrets/**\" --project demo --actor human:you",
            next_en: "List the entries",
            next_zh: "列出紅名單",
            next_cmd: "wefton red-list list --actor human:you",
            extra: None,
        },
    ),
    (
        "red-list list",
        RouteDetail {
            example: "wefton red-list list --actor human:you",
            next_en: "Add one more path",
            next_zh: "再新增一路徑",
            next_cmd: "wefton red-list add \"**/secrets/**\" --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "red-list remove",
        RouteDetail {
            example: "wefton red-list remove \"**/secrets/**\" --project demo --actor human:you",
            next_en: "List the entries",
            next_zh: "列出紅名單",
            next_cmd: "wefton red-list list --actor human:you",
            extra: None,
        },
    ),
    (
        "relations",
        RouteDetail {
            example: "wefton relations handle_lease --kind callers --depth 2",
            next_en: "Search where the symbol is used",
            next_zh: "搜尋符號的使用位置",
            next_cmd: "wefton search \"handle_lease\" --source code --code-kind symbol",
            extra: None,
        },
    ),
    (
        "resource require",
        RouteDetail {
            example: "wefton doctor --no-canary",
            next_en: "Check the runner is up",
            next_zh: "確認執行器運作中",
            next_cmd: "wefton runner status --project demo",
            extra: None,
        },
    ),
    (
        "result ack",
        RouteDetail {
            example: "wefton task show task-7 --project demo --actor human:you",
            next_en: "View the project scorecard",
            next_zh: "查看專案記分板",
            next_cmd: "wefton scorecard --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "review assign",
        RouteDetail {
            example: "wefton review assign task-7 --project demo --actor human:you --reviewer reviewer1 --note \"Focus on lease paths.\"",
            next_en: "Wait for the reviewer's answer, then read its verdict",
            next_zh: "等待審查者的回覆，然後閱讀其裁決",
            next_cmd: "wefton wait --project demo --actor human:you --timeout 540",
            extra: None,
        },
    ),
    (
        "review bisect",
        RouteDetail {
            example: "wefton review bisect --project demo --base <oid> --members <oid>,<oid> --integration-ref refs/integration/batch-9 --actor human:you",
            next_en: "Promote the good batch",
            next_zh: "推進良好的批次",
            next_cmd: "wefton review promote --task task-7 --project demo --integration-ref refs/heads/wefton/demo/worker-1 --expect-main <main-oid> --actor human:you",
            extra: None,
        },
    ),
    (
        "review integrate",
        RouteDetail {
            example: "wefton review integrate --project demo --actor human:you --json",
            next_en: "Promote the planned batch",
            next_zh: "推進規劃好的批次",
            next_cmd: "wefton review promote --project demo --batch <id> --expect-tip <oid> --version <n> --expect-main <main-oid> --actor human:you",
            extra: None,
        },
    ),
    (
        "review ledger explain",
        RouteDetail {
            example: "wefton review ledger explain --task task-7 --choice choice-3 --project demo --actor human:you",
            next_en: "Browse ledger history",
            next_zh: "瀏覽帳本歷史",
            next_cmd: "wefton review ledger query --project demo --actor human:you --limit 20",
            extra: None,
        },
    ),
    (
        "review ledger export",
        RouteDetail {
            example: "wefton review ledger export --task task-7 --project demo --actor human:you --out /tmp/demo-run-9.bundle",
            next_en: "Verify the exported bundle",
            next_zh: "驗證匯出的執行包",
            next_cmd: "wefton review ledger verify --bundle /tmp/demo-run-9.bundle --project demo",
            extra: None,
        },
    ),
    (
        "review ledger query",
        RouteDetail {
            example: "wefton review ledger query --project demo --actor human:you --batch batch-9 --limit 20",
            next_en: "Explain one model choice",
            next_zh: "解釋一筆模型選擇",
            next_cmd: "wefton review ledger explain --task task-7 --choice choice-3 --project demo",
            extra: None,
        },
    ),
    (
        "review ledger verify",
        RouteDetail {
            example: "wefton review ledger verify --bundle /tmp/demo-run-9.bundle --project demo",
            next_en: "Check the task's next step",
            next_zh: "查看任務的下一步",
            next_cmd: "wefton task show task-7 --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "review promote",
        RouteDetail {
            example: "wefton review promote --task task-7 --project demo --integration-ref refs/heads/wefton/demo/worker-1 --expect-main <main-oid> --actor human:you",
            next_en: "Verify the review submission",
            next_zh: "驗證審查提交",
            next_cmd: "wefton review verify --task task-7 --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "review record",
        RouteDetail {
            example: "wefton review record task-7 --project demo --actor human:you --reviewer reviewer1 --verdict PASS --summary \"Lease accounting matches the ledger.\" --close",
            next_en: "Verify the review submission",
            next_zh: "驗證審查提交",
            next_cmd: "wefton review verify --task task-7 --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "review verify",
        RouteDetail {
            example: "wefton review verify --task task-7 --project demo --actor human:you",
            next_en: "Read the task and its report",
            next_zh: "查看任務和回報",
            next_cmd: "wefton task show task-7 --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "runner resume",
        RouteDetail {
            example: "wefton runner resume --data-dir ~/.local/share/wefton",
            next_en: "Check runner status",
            next_zh: "查看執行器狀態",
            next_cmd: "wefton runner status --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "runner run",
        RouteDetail {
            example: "wefton runner run --project demo --actor human:you --once",
            next_en: "Check runner status",
            next_zh: "查看執行器狀態",
            next_cmd: "wefton runner status --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "runner start",
        RouteDetail {
            example: "wefton runner start --project demo --actor human:you --interval 30 --daemon",
            next_en: "Check runner status",
            next_zh: "查看執行器狀態",
            next_cmd: "wefton runner status --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "runner status",
        RouteDetail {
            example: "wefton runner status --project demo --actor human:you",
            next_en: "View the project scorecard",
            next_zh: "查看專案記分板",
            next_cmd: "wefton scorecard --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "runner stop",
        RouteDetail {
            example: "wefton runner stop --project demo --actor human:you",
            next_en: "Start the runner again",
            next_zh: "重新啟動執行器",
            next_cmd: "wefton runner start --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "runner watchdog",
        RouteDetail {
            example: "wefton runner watchdog --project demo --actor human:you",
            next_en: "Check runner status",
            next_zh: "查看執行器狀態",
            next_cmd: "wefton runner status --project demo",
            extra: None,
        },
    ),
    (
        "runtime community add",
        RouteDetail {
            example: "wefton runtime community add --manifest ./demo-acp.json --runtime-binary /usr/local/bin/demo-acp --pin-sha256 9f2c4a1b7e3d5f60816293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8 --accept-unverified --actor human:ann",
            next_en: "List community runtimes",
            next_zh: "列出社群執行環境",
            next_cmd: "wefton runtime community list",
            extra: None,
        },
    ),
    (
        "runtime community list",
        RouteDetail {
            example: "wefton runtime community list",
            next_en: "Log in to the runtime",
            next_zh: "登入執行環境",
            next_cmd: "wefton runtime community login --runtime unverified.demo-acp --actor human:ann",
            extra: None,
        },
    ),
    (
        "runtime community login",
        RouteDetail {
            example: "wefton runtime community login --runtime unverified.demo-acp --actor human:ann",
            next_en: "View the runtime scorecard",
            next_zh: "查看執行環境記分板",
            next_cmd: "wefton scorecard --project demo --actor human:you --runtime demo-acp",
            extra: None,
        },
    ),
    (
        "runtime community remove",
        RouteDetail {
            example: "wefton runtime community remove --runtime unverified.demo-acp --actor human:ann",
            next_en: "List community runtimes",
            next_zh: "列出社群執行環境",
            next_cmd: "wefton runtime community list",
            extra: None,
        },
    ),
    (
        "runtime-hold clear",
        RouteDetail {
            example: "wefton runtime-hold clear --pool openai.codex --group default --actor human:you",
            next_en: "Check runner status",
            next_zh: "查看執行器狀態",
            next_cmd: "wefton runner status --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "sandbox clear-grant",
        RouteDetail {
            example: "wefton sandbox clear-grant grant-9f2",
            next_en: "Create an agent space",
            next_zh: "建立代理空間",
            next_cmd: "wefton sandbox space create --agent agent-7",
            extra: None,
        },
    ),
    (
        "sandbox explain",
        RouteDetail {
            example: "wefton sandbox explain --agent agent-7 --agent-sid S-1-5-21-1 --env-sid S-1-5-21-2 --path C:\\wefton\\work",
            next_en: "Create an agent space",
            next_zh: "建立代理空間",
            next_cmd: "wefton sandbox space create --agent agent-7",
            extra: None,
        },
    ),
    (
        "sandbox probe",
        RouteDetail {
            example: "wefton sandbox probe --mode process-container",
            next_en: "Set up the sandbox",
            next_zh: "設定沙盒",
            next_cmd: "wefton sandbox setup",
            extra: None,
        },
    ),
    (
        "sandbox prove",
        RouteDetail {
            example: "wefton sandbox prove",
            next_en: "Create an agent space",
            next_zh: "建立代理空間",
            next_cmd: "wefton sandbox space create --agent agent-7",
            extra: None,
        },
    ),
    (
        "sandbox revoke",
        RouteDetail {
            example: "wefton sandbox revoke --all",
            next_en: "Set up the sandbox",
            next_zh: "設定沙盒",
            next_cmd: "wefton sandbox setup",
            extra: None,
        },
    ),
    (
        "sandbox setup",
        RouteDetail {
            example: "wefton sandbox setup",
            next_en: "Run the canary probes",
            next_zh: "執行金絲雀探測",
            next_cmd: "wefton sandbox prove",
            extra: None,
        },
    ),
    (
        "sandbox space",
        RouteDetail {
            example: "wefton sandbox space create --agent agent-7",
            next_en: "Check access for the space",
            next_zh: "檢查空間存取權限",
            next_cmd: "wefton sandbox explain --agent agent-7 --agent-sid S-1-5-21-1 --env-sid S-1-5-21-2",
            extra: None,
        },
    ),
    (
        "scorecard",
        RouteDetail {
            example: "wefton scorecard --project demo --actor human:you --since 24h",
            next_en: "Check runner status",
            next_zh: "查看執行器狀態",
            next_cmd: "wefton runner status --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "search",
        RouteDetail {
            example: "wefton search \"lease renewal\" --source code --code-kind symbol",
            next_en: "Inspect one symbol's relations",
            next_zh: "查看單一符號的關係",
            next_cmd: "wefton relations handle_lease --kind callers",
            extra: None,
        },
    ),
    (
        "session run",
        RouteDetail {
            example: "wefton session run --agent worker-1 --project demo --actor human:you --write",
            next_en: "Inspect held work",
            next_zh: "查看暫停的工作",
            next_cmd: "wefton session holds --project demo",
            extra: None,
        },
    ),
    (
        "session recover",
        RouteDetail {
            example: "wefton session recover --project demo",
            next_en: "List remaining held work",
            next_zh: "列出剩餘暫停的工作",
            next_cmd: "wefton session holds --project demo",
            extra: None,
        },
    ),
    (
        "session holds",
        RouteDetail {
            example: "wefton session holds --project demo",
            next_en: "Resolve one held item",
            next_zh: "解除一項暫停",
            next_cmd: "wefton session release --project demo --work task-7 --outcome settled --reason \"work finished\"",
            extra: None,
        },
    ),
    (
        "session release",
        RouteDetail {
            example: "wefton session release --project demo --work task-7 --outcome settled --reason \"work finished\" --actor human:you",
            next_en: "Verify nothing is still held",
            next_zh: "確認無暫停項目",
            next_cmd: "wefton session holds --project demo",
            extra: Some(
                "A person or the current project leader can release a hold. Check external effects first. / 人員或現任專案組長可解除暫停，請先確認外部操作的結果。",
            ),
        },
    ),
    (
        "session stop",
        RouteDetail {
            example: "wefton session stop --agent worker-1 --actor human:you --project demo",
            next_en: "Restart the session",
            next_zh: "重新啟動工作階段",
            next_cmd: "wefton session run --agent worker-1 --project demo --actor human:you --write",
            extra: None,
        },
    ),
    (
        "settings show",
        RouteDetail {
            example: "wefton settings show --project demo",
            next_en: "Change one setting",
            next_zh: "變更一項設定",
            next_cmd: "wefton settings set --project demo --actor human:you heartbeat_s 60",
            extra: None,
        },
    ),
    (
        "settings set",
        RouteDetail {
            example: "wefton settings set --project demo --actor human:you heartbeat_s 60",
            next_en: "Verify the new value",
            next_zh: "確認新值",
            next_cmd: "wefton settings show --project demo",
            extra: None,
        },
    ),
    (
        "setup",
        RouteDetail {
            example: "wefton setup --defaults",
            next_en: "Check system status",
            next_zh: "查看系統狀態",
            next_cmd: "wefton status",
            extra: Some(
                "Fetch a vendor CLI: wefton setup fetch --runtime <id> --actor <actor> [--check] / 下載廠商 CLI：wefton setup fetch --runtime <id> --actor <actor> [--check]. List skill targets: wefton setup --operation skills / 列出技能目標：wefton setup --operation skills. Install the skills: wefton setup --operation skills-copy --target <dir> --confirmed / 安裝技能：wefton setup --operation skills-copy --target <dir> --confirmed.",
            ),
        },
    ),
    (
        "skill add",
        RouteDetail {
            example: "wefton skill add ./skills/pdf-tables --project demo --actor human:you",
            next_en: "See what agents may get",
            next_zh: "查看代理可取得的技能",
            next_cmd: "wefton skill list --project demo",
            extra: Some(
                "The folder holds SKILL.md with a name (the folder's name) and a description. What is approved is its content now: after a change agents do not get it until you add it again. / 資料夾內有 SKILL.md，含 name（與資料夾同名）與 description。核准的是目前內容：變更後，重新加入前代理不會取得。",
            ),
        },
    ),
    (
        "skill list",
        RouteDetail {
            example: "wefton skill list --project demo",
            next_en: "See which skills a task finds",
            next_zh: "查看任務會找到哪些技能",
            next_cmd: "wefton skill route --project demo --task \"summarize weekly usage\"",
            extra: None,
        },
    ),
    (
        "skill remove",
        RouteDetail {
            example: "wefton skill remove pdf-tables --project demo --actor human:you",
            next_en: "See what is left",
            next_zh: "查看剩下的技能",
            next_cmd: "wefton skill list --project demo",
            extra: None,
        },
    ),
    (
        "skill route",
        RouteDetail {
            example: "wefton skill route --project demo --task \"summarize weekly usage\" --top 3",
            next_en: "Create the task",
            next_zh: "建立工作",
            next_cmd: "wefton task create --project demo --actor human:you --brief-file brief.md",
            extra: None,
        },
    ),
    (
        "status",
        RouteDetail {
            example: "wefton status",
            next_en: "Check usage status",
            next_zh: "查看用量狀態",
            next_cmd: "wefton usage status --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "task close",
        RouteDetail {
            example: "wefton task close task-7 --actor human:you",
            next_en: "Show the closed task",
            next_zh: "查看已關閉的工作",
            next_cmd: "wefton task show task-7 --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "task report",
        RouteDetail {
            example: "wefton task report task-7 --project demo --actor agent:agent_worker --owner-epoch 1 --summary \"COMPLETE: CSV export tested\"",
            next_en: "Close the task",
            next_zh: "關閉工作",
            next_cmd: "wefton task close task-7 --actor human:you",
            extra: None,
        },
    ),
    (
        "task return",
        RouteDetail {
            example: "wefton task return task-7 --project demo --actor human:you --reason \"needs rework\"",
            next_en: "Show the returned task",
            next_zh: "查看退回的工作",
            next_cmd: "wefton task show task-7 --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "task list",
        RouteDetail {
            example: "wefton task list --project demo --actor human:you",
            next_en: "Show one task",
            next_zh: "查看單一工作",
            next_cmd: "wefton task show task-7 --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "task create",
        RouteDetail {
            example: "wefton task create --project demo --actor human:you --brief-file brief.md --tier T1",
            next_en: "Show the new task",
            next_zh: "查看新工作",
            next_cmd: "wefton task show task-7 --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "task set-due",
        RouteDetail {
            example: "wefton task set-due task-7 +4h --project demo --actor human:you",
            next_en: "Show the task deadline",
            next_zh: "查看任務到期時間",
            next_cmd: "wefton task show task-7 --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "task show",
        RouteDetail {
            example: "wefton task show task-7 --project demo --actor human:you",
            next_en: "Report progress",
            next_zh: "回報進度",
            next_cmd: "wefton task report task-7 --actor human:you --summary \"PARTIAL: half done\"",
            extra: None,
        },
    ),
    (
        "task reply",
        RouteDetail {
            example: "wefton task reply turn-7 --project demo",
            next_en: "Show the task",
            next_zh: "檢視工作",
            next_cmd: "wefton task show task-7 --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "task precheck",
        RouteDetail {
            example: "wefton task precheck task-7 --project demo --actor agent:agent_worker",
            next_en: "Show the task",
            next_zh: "檢視工作",
            next_cmd: "wefton task show task-7 --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "task waive-checks",
        RouteDetail {
            example: "wefton task waive-checks task-7 --actor agent:agent_lead --reason \"checks flaky, verified manually\"",
            next_en: "Close the task",
            next_zh: "關閉工作",
            next_cmd: "wefton task close task-7 --actor human:you",
            extra: None,
        },
    ),
    (
        "task hand-over",
        RouteDetail {
            example: "wefton task hand-over task-7 --project demo --actor human:you --agent worker-2",
            next_en: "Show the handed-over task",
            next_zh: "查看移交的工作",
            next_cmd: "wefton task show task-7 --project demo --actor human:you",
            extra: Some(
                "The new seat's branch and worktree start at the carried commit: the old seat's branch tip plus, when there is any, one commit 'unfinished work of <seat>' of the worktree as it lies. The new seat's brief says whose work is in its branch and how many commits it holds, as unproven; the old folder stays as it is until the task is closed. An untracked file of the new seat that collides with nothing stays where it is and the hand-over goes on. Ignored files are named in the brief and the notice, secret-looking files are never committed, only named. When work cannot be carried (too large, unreadable), the hand-over refuses and names the folder; only --without-work proceeds without it, and records that decision. / 新席位的分支與工作樹從攜帶提交開始：舊席位的分支尖加上（若有）工作樹現狀的一個「unfinished work of <席位>」提交。新席位的簡報會說明分支中是誰的工作、有幾個提交，並標為未經驗證；舊資料夾原處未動，直到任務結案。新席位未衝突的未追蹤檔案原處保留，移交繼續。忽略檔案會在簡報與通知中列名，疑似機密檔案永不提交、只列名。工作無法攜帶（過大、無法讀取）時，移交會拒絕並指出資料夾；只有 --without-work 會不攜帶工作繼續，並記下該決定。",
            ),
        },
    ),
    (
        "task waive-dependency",
        RouteDetail {
            example: "wefton task waive-dependency task-7 --depends-on task-6 --project demo --actor human:you",
            next_en: "Show the task",
            next_zh: "檢視工作",
            next_cmd: "wefton task show task-7 --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "uninstall",
        RouteDetail {
            example: "wefton uninstall",
            next_en: "Confirm the removal",
            next_zh: "確認移除",
            next_cmd: "wefton uninstall --yes --plan <id>",
            extra: Some(
                "Stop runners and wait for active seats first. Confirm with the printed command. Only the unchanged program recorded by install.sh and matching autostart files go. Changed files are named and kept. All folders, project records, sign-in copies, downloads, runtimes and skills stay. If interrupted, preview again with the same program. If it is gone, removal finished. / 請先停止執行器並等候席位完成工作，再用列出的指令確認。只會移除 install.sh 記錄且未變更的程式，以及相符的自動啟動檔案。已變更的檔案會列出並保留。所有資料夾、專案紀錄、登入副本、下載檔、執行環境與技能都會保留。若中斷，請用同一程式重新預覽。程式已不在即表示移除完畢。",
            ),
        },
    ),
    (
        "update",
        RouteDetail {
            example: "wefton update --check",
            next_en: "Install the latest release",
            next_zh: "安裝最新發行版本",
            // Installing is a person's act.
            next_cmd: "wefton update --actor human:<name>",
            extra: None,
        },
    ),
    (
        "usage",
        RouteDetail {
            example: "wefton usage --project demo --actor human:you",
            next_en: "Show quota status",
            next_zh: "查看配額狀態",
            next_cmd: "wefton usage status --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "usage alerts",
        RouteDetail {
            example: "wefton usage alerts --project demo --actor human:you",
            next_en: "Pull the detailed report",
            next_zh: "拉取詳細報告",
            next_cmd: "wefton usage report --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "usage report",
        RouteDetail {
            example: "wefton usage report --project demo --actor human:you --group-by day",
            next_en: "Check active alerts",
            next_zh: "查看使用提醒",
            next_cmd: "wefton usage alerts --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "usage status",
        RouteDetail {
            example: "wefton usage status --project demo --actor human:you",
            next_en: "Pull the detailed report",
            next_zh: "拉取詳細報告",
            next_cmd: "wefton usage report --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "version",
        RouteDetail {
            example: "wefton version",
            next_en: "Check system status",
            next_zh: "查看系統狀態",
            next_cmd: "wefton status",
            extra: None,
        },
    ),
    (
        "wait",
        RouteDetail {
            example: "wefton wait --project demo --actor human:you --timeout 540",
            next_en: "Wait for one agent's events",
            next_zh: "等待單一代理的事件",
            next_cmd: "wefton wait --project demo --actor human:you --agent worker-1 --timeout 540",
            extra: None,
        },
    ),
    (
        "web fetch",
        RouteDetail {
            example: "wefton web fetch https://example.com/docs --project demo --actor human:you",
            next_en: "Create a follow-up task",
            next_zh: "建立後續工作",
            next_cmd: "wefton task create --project demo --actor human:you --brief-file brief.md",
            extra: None,
        },
    ),
    (
        "guide",
        RouteDetail {
            example: "wefton guide",
            next_en: "Read just one page",
            next_zh: "查閱單一主題",
            next_cmd: "wefton guide code",
            extra: None,
        },
    ),
    (
        "mcp",
        RouteDetail {
            example: "wefton mcp --profile leader",
            next_en: "Read the leader guide first",
            next_zh: "先讀負責人指南",
            next_cmd: "wefton guide",
            extra: Some(
                "Remote use: ssh user@host wefton mcp / 遠端使用：ssh user@host wefton mcp. WEFTON_MCP_MAX_CALLS caps tool calls per session / 每個工作階段的呼叫上限由 WEFTON_MCP_MAX_CALLS 控制.",
            ),
        },
    ),
    (
        "mcp-server decide",
        RouteDetail {
            example: "wefton mcp-server decide <id> --principal human:owner --approve --rationale \"needed\"",
            next_en: "Replay the decision",
            next_zh: "重播裁決",
            next_cmd: "wefton mcp-server replay --project demo --actor human:owner",
            extra: Some(
                "A person can approve their own proposal. An agent cannot decide its own proposal. / 人可以核准自己提出的提案。代理不能裁決自己的提案。",
            ),
        },
    ),
    (
        "mcp-server list",
        RouteDetail {
            example: "wefton mcp-server list --project demo",
            next_en: "Decide a proposal",
            next_zh: "裁決提案",
            next_cmd: "wefton mcp-server decide <id> --principal human:owner --approve",
            extra: None,
        },
    ),
    (
        "mcp-server propose",
        RouteDetail {
            example: "wefton mcp-server propose --project demo --actor human:owner --name grep --purpose \"search files\" --transport stdio --command \"rg\"",
            next_en: "List proposals",
            next_zh: "列出提案",
            next_cmd: "wefton mcp-server list --project demo",
            extra: None,
        },
    ),
    (
        "mcp-server replay",
        RouteDetail {
            example: "wefton mcp-server replay --project demo --actor human:owner",
            next_en: "List proposals",
            next_zh: "列出提案",
            next_cmd: "wefton mcp-server list --project demo",
            extra: None,
        },
    ),
    (
        "mcp-server revoke",
        RouteDetail {
            example: "wefton mcp-server revoke --principal human:owner",
            next_en: "List proposals",
            next_zh: "列出提案",
            next_cmd: "wefton mcp-server list --project demo",
            extra: None,
        },
    ),
    (
        "mod list",
        RouteDetail {
            example: "wefton mod list --project demo",
            next_en: "Check a mod folder",
            next_zh: "檢查 mod 資料夾",
            next_cmd: "wefton mod check ./mymod",
            extra: None,
        },
    ),
    (
        "mod check",
        RouteDetail {
            example: "wefton mod check ./mymod",
            next_en: "Choose it for the project",
            next_zh: "選為專案使用的 mod",
            next_cmd: "wefton mod use ./mymod --project demo --actor human:you",
            extra: None,
        },
    ),
    (
        "mod copy",
        RouteDetail {
            example: "wefton mod copy builtin ./mymod",
            next_en: "Check the new folder",
            next_zh: "檢查新資料夾",
            next_cmd: "wefton mod check ./mymod",
            extra: None,
        },
    ),
    (
        "mod use",
        RouteDetail {
            example: "wefton mod use ./mymod --project demo --actor human:you",
            next_en: "List the choice",
            next_zh: "列出專案的選擇",
            next_cmd: "wefton mod list --project demo",
            extra: None,
        },
    ),
];

/// One example and the next step for a route.
pub fn route_detail(route: &str) -> Option<RouteDetail> {
    ROUTE_DETAILS
        .iter()
        .find(|(name, _)| *name == route)
        .map(|(_, detail)| *detail)
}

/// One sentence per group, `en / zh`, for MCP tool descriptions.
const GROUP_SENTENCES: &[(&str, &str)] = &[
    (
        "agent",
        "List seats and manage agent lifecycles. / 列出席位並管理代理生命週期。",
    ),
    (
        "api-route",
        "Store API keys and model routes: set, list, check, remove, and order entries. / 儲存 API 金鑰與模型路由：設定、列出、檢查、移除與排序項目。",
    ),
    (
        "backup",
        "Back up and restore the data directory. / 備份與還原資料目錄。",
    ),
    (
        "batch",
        "Run commands or JSON Lines in order from a file. / 依序執行檔案中的指令或 JSON Lines。",
    ),
    (
        "browser",
        "Drive a project browser session: open, snapshot, find, act, shoot, close. / 操作專案瀏覽器工作階段：開啟、快照、尋找、操作、截圖、關閉。",
    ),
    (
        "context",
        "Inspect and manage per-agent context policies. / 檢視與管理各代理的上下文政策。",
    ),
    (
        "desktop",
        "Drive the host desktop: start, stop, tree, find, act, shoot. / 操作主機桌面：啟動、停止、結構、尋找、操作、截圖。",
    ),
    (
        "dispatch",
        "Plan, launch, and track dispatched work with telemetry. / 規劃、啟動並以遙測追蹤派工。",
    ),
    (
        "doctor",
        "Check the host and data directory without changing anything unless --clean (--fix on Windows). / 檢查主機與資料目錄，不變更任何狀態，除非 --clean（Windows 上為 --fix）。",
    ),
    (
        "find",
        "Search the code index: symbols, references, callers, text, and files. / 搜尋程式碼索引：符號、參照、呼叫者、文字與檔案。",
    ),
    (
        "guide",
        "Print the first-run leader guide. / 印出新任負責人指南。",
    ),
    (
        "home",
        "Open files and folders read-only to project agents. / 將檔案與資料夾以唯讀方式開放給專案代理。",
    ),
    (
        "index",
        "Build, verify, prune, and measure the code index. / 建置、驗證、清理並量測程式碼索引。",
    ),
    (
        "index-status",
        "Show index and library status in one read. / 一次讀取索引與知識庫狀態。",
    ),
    (
        "inbox",
        "Show what waits for the leader, each with its next command. / 顯示等待負責人的事項與下一步。",
    ),
    (
        "leader",
        "Coordinate the per-project leadership lock. / 協調各專案的領導鎖。",
    ),
    (
        "library",
        "Index project docs and search them back. / 為專案文件建索引並搜尋。",
    ),
    (
        "login",
        "Sign CLIs in and out on this machine. / 在本機登入及登出各 CLI。",
    ),
    (
        "maintenance",
        "Run one maintenance pass over due work. / 對到期工作執行一次維護。",
    ),
    (
        "mcp",
        "Serve wefton over MCP on stdin/stdout. / 以 MCP 在標準輸入輸出上提供 wefton。",
    ),
    (
        "mcp-server",
        "Review MCP server proposals: list, propose, decide, replay, revoke. / 審查 MCP 伺服器提案：列出、提案、裁決、重播、撤銷。",
    ),
    (
        "message",
        "Talk to a working agent mid-run. / 在執行中途與代理對話。",
    ),
    (
        "mod",
        "Manage project mods: list, check, copy, use. / 管理專案 mod：列出、檢查、複製、選用。",
    ),
    (
        "models",
        "List models each tool offers. / 列出各工具提供的模型。",
    ),
    (
        "optimize",
        "Control the project optimizer lifecycle. / 控制專案最佳化器的生命週期。",
    ),
    (
        "outline",
        "Sketch file structure before reading. / 閱讀前先看檔案結構。",
    ),
    (
        "project",
        "Open projects and manage their memory. / 開啟專案並管理其記憶。",
    ),
    (
        "promise",
        "Record, list, and complete promises with deadlines. / 記錄、列出並完成有到期時間的承諾。",
    ),
    (
        "red-list",
        "Guard host paths from agent access. / 保護主機路徑不被代理存取。",
    ),
    (
        "relations",
        "Inspect callers, callees, references, or impact for one symbol. / 查詢單一符號的呼叫者、被呼叫者、參照或影響範圍。",
    ),
    (
        "resource",
        "Windows build requests are unavailable in the standard release. / 標準版無法要求 Windows 建置。",
    ),
    (
        "result",
        "Result acknowledgement is unavailable in the standard release. Read the task instead. / 標準版無法確認結果，請查看任務。",
    ),
    (
        "review",
        "Assign reviewers, record verdicts, bisect batches, and audit the review ledger. / 指派審查者、記錄裁決、二分定位批次，並稽核審查帳本。",
    ),
    (
        "runner",
        "Start, stop, and inspect the background task runner. / 啟動、停止並查看背景任務執行器。",
    ),
    (
        "runtime",
        "Add, list, log in to, and remove community runtimes. / 新增、列出、登入及移除社群執行環境。",
    ),
    (
        "runtime-hold",
        "Clear a runtime pool hold and lift project pacing. / 清除執行環境資源池暫停並解除專案配速。",
    ),
    (
        "sandbox",
        "Set up, probe, and manage Windows sandbox spaces and access entries. / 設定、探測並管理 Windows 沙盒空間與存取項目。",
    ),
    (
        "scorecard",
        "Show the project scorecard. / 顯示專案記分板。",
    ),
    (
        "search",
        "Search code and documents with labelled sections. / 以標示區段搜尋程式碼與文件。",
    ),
    (
        "session",
        "Run, stop, recover, and release agent sessions. / 執行、停止、復原與解除代理工作階段。",
    ),
    (
        "settings",
        "Show and change project settings. / 顯示與變更專案設定。",
    ),
    (
        "setup",
        "Initialize the data directory, sandbox, and sign-in. / 初始化資料目錄、沙盒與登入。",
    ),
    (
        "skill",
        "Approve the skills a project's agents may get, list and remove them. / 核准、列出、移除專案代理可取得的技能。",
    ),
    (
        "status",
        "Show data directory, project, and plugin status. / 顯示資料目錄、專案與外掛狀態。",
    ),
    (
        "task",
        "Create, show, report, waive, and close tasks. / 建立、查看、回報、豁免與關閉工作。",
    ),
    (
        "uninstall",
        "Remove this wefton installation and keep all data. / 移除此 wefton 安裝並保留所有資料。",
    ),
    (
        "update",
        "Check for or install the newest wefton release. / 檢查或安裝最新版 wefton。",
    ),
    (
        "usage",
        "Show usage, quotas, alerts, and reports. / 顯示用量、配額、提醒與報告。",
    ),
    ("version", "Show the wefton version. / 顯示 wefton 版本。"),
    (
        "wait",
        "Wait for events and print the next cursor. / 等待事件並列印下一個游標。",
    ),
    ("web", "Fetch a web page for an agent. / 為代理抓取網頁。"),
];

/// One sentence per group, `en / zh`, for MCP tool descriptions.
pub fn group_sentence(group: &str) -> Option<&'static str> {
    GROUP_SENTENCES
        .iter()
        .find(|(name, _)| *name == group)
        .map(|(_, sentence)| *sentence)
}

/// The leader guide body: the leader skill without its `---` front matter.
/// One text feeds `wefton guide`, `wefton --help`, setup's finish, and the
/// MCP instructions, so they can never drift apart.
pub fn leader_guide_text() -> &'static str {
    const SKILL: &str = include_str!("../../../assets/skills/wefton-leader/SKILL.md");
    let Some(after_open) = SKILL.strip_prefix("---\n") else {
        return SKILL;
    };
    match after_open.find("\n---\n") {
        Some(at) => after_open[at + 5..].trim_start(),
        None => SKILL,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_feature_ports::commands::catalog;

    #[test]
    fn worker_scope_measure_is_in_both_help_languages() {
        let en = include_str!("../../../assets/skills/wefton-leader/references/help.md");
        let zh = include_str!("../../../assets/locales/guide/help.md");
        for phrase in [
            "Ordered work is not too big",
            "commit each finished step",
            "remaining work named",
            "next turn starts automatically",
            "parts need different people",
            "contradict each other",
            "limit cannot hold",
            "never ask the same question again",
        ] {
            assert!(en.contains(phrase), "missing {phrase}");
        }
        for phrase in [
            "有先後順序的工作不算太大",
            "每完成一步就提交並繼續",
            "列出剩餘工作",
            "下一回合會自動開始",
            "需要不同的人",
            "互相矛盾",
            "無法遵守簡報本身的限制",
            "不要再問同一問題",
        ] {
            assert!(zh.contains(phrase), "missing {phrase}");
        }
    }

    #[test]
    fn guide_map_help_covers_every_group_route_and_flag() {
        for spec in catalog::GROUPS {
            assert!(
                group_sentence(spec.group).is_some(),
                "group {} has no sentence",
                spec.group
            );
            for route in spec.routes {
                assert!(
                    route_detail(route.route).is_some(),
                    "route {} has no detail",
                    route.route
                );
                for flag in route.flags {
                    assert!(
                        flag_blurb(flag.name).is_some(),
                        "flag --{} of {} has no blurb",
                        flag.name,
                        route.route
                    );
                }
            }
        }
        assert!(
            leader_guide_text().contains("wefton setup"),
            "the guide walks the first run"
        );
    }

    #[test]
    fn destructive_force_help_names_the_kept_place() {
        // `maintenance --force` destroys uncommitted work, so its
        // help must say where the work survives. Any future destructive
        // force flag gets the same sentence or this test names it.
        let detail = route_detail("maintenance").expect("maintenance detail");
        let extra = detail.extra.expect("maintenance force note");
        assert!(
            extra.contains("refs/wefton/kept"),
            "maintenance help must name the kept ref: {extra}"
        );
        assert!(
            extra.contains("--force"),
            "maintenance help must name the flag: {extra}"
        );
    }

    #[test]
    fn no_change_claims_name_their_exception() {
        // A route that promises "without changing anything" must
        // name the flag that does change things, or the next --clean
        // ships behind the same false promise.
        for spec in catalog::GROUPS {
            for route in spec.routes {
                let Some(about) = route.about else {
                    continue;
                };
                if about.contains("without changing anything") {
                    assert!(
                        about.contains("unless --"),
                        "route {} promises no change without naming its exception: {about}",
                        route.route
                    );
                }
            }
        }
    }

    #[test]
    fn tables_name_no_phantom() {
        for (route, _) in ROUTE_DETAILS {
            assert!(catalog::route(route).is_some(), "phantom route key {route}");
        }
        for (group, _) in GROUP_SENTENCES {
            assert!(catalog::group(group).is_some(), "phantom group key {group}");
        }
    }

    #[test]
    fn community_mutation_examples_name_a_person() {
        for route in ["runtime community remove", "runtime community add"] {
            let example = route_detail(route).unwrap().example;
            let words = split_words(example);
            assert!(
                words.windows(2).any(|pair| pair[0] == "--actor"
                    && pair[1]
                        .strip_prefix("human:")
                        .is_some_and(|name| !name.is_empty())),
                "{example}"
            );
        }
    }

    #[test]
    fn help_never_suggests_unshipped_commands() {
        for (route, detail) in ROUTE_DETAILS {
            for command in [detail.example, detail.next_cmd] {
                assert!(
                    !command.starts_with("wefton result ack")
                        && !command.starts_with("wefton resource require"),
                    "{route}: {command}"
                );
            }
        }
    }

    #[test]
    fn examples_name_real_commands() {
        for (route, detail) in ROUTE_DETAILS {
            check_command(detail.example, route);
            check_command(detail.next_cmd, route);
        }
    }

    #[test]
    fn guide_names_real_commands() {
        // Every `wefton ...` span of the leader guide names a catalog route
        // with flags that route takes, so the guide can never send a first
        // run at a command that does not exist. `help` is CLI-handled, not
        // a catalog route, and is covered by the help tests instead.
        let guide = leader_guide_text();
        // A display name is fine for spawn, but the lease and every agent
        // actor require the id returned by spawn.
        assert!(guide.contains("agentId"));
        assert!(guide.contains("wefton leader acquire --agent <agent-id>"));
        assert!(guide.contains("--actor agent:<agent-id>"));
        assert!(!guide.contains("agent:<you>"));
        // The leader can resume a paused seat, but cannot run the
        // worker's session with the leader's own inbox identity.
        assert!(guide.contains("wefton agent resume <worker>"));
        assert!(!guide.contains("wefton session run"));
        let checked = check_skill_spans(guide, "leader guide");
        assert!(
            checked >= 20,
            "the guide lost its commands (checked {checked})"
        );
    }

    #[test]
    fn support_skills_name_real_commands() {
        // The install and handover skills name setup/review/close commands;
        // each names a catalog route with flags that route takes. Bare
        // group mentions (`wefton find`) are prose, not commands.
        const WEFTON: &str = include_str!("../../../assets/skills/wefton/SKILL.md");
        const HANDOVER: &str = include_str!("../../../assets/skills/wefton-handover/SKILL.md");
        assert!(
            check_skill_spans(WEFTON, "wefton skill") >= 25,
            "the install skill lost its commands"
        );
        check_handover_skill(HANDOVER);
    }

    fn check_handover_skill(text: &str) {
        // These are the existing handover actions. Additional valid commands
        // are welcome, but must pass the same catalog and flag checks.
        for required in [
            "wefton settings set review.second_look_percent 10 --project <id> --actor agent:<you>",
            "wefton optimize stats --project <id>",
            "wefton review record --task <id> --project <id> --actor <actor> --reviewer <reviewer> --verdict PASS --summary CONFIRM",
            "wefton task return <id> --project <id> --actor <actor> --reason \"reason\"",
            "wefton status --json",
            "wefton review promote --task <task-id> --project <id> --expect-main <main-oid> --actor <leader>",
            "wefton task close <task-id> --project <id> --actor <leader> --data-dir <dir>",
        ] {
            assert!(
                text.split('`')
                    .enumerate()
                    .any(|(i, span)| i % 2 == 1 && span == required),
                "handover skill lost command: {required}"
            );
        }
        check_skill_spans(text, "handover skill");
    }

    #[test]
    fn handover_skill_accepts_independent_additions_but_rejects_bad_commands() {
        let original = include_str!("../../../assets/skills/wefton-handover/SKILL.md");
        let joined =
            format!("{original}\n`wefton status --json`\n`wefton optimize stats --project <id>`\n");
        check_handover_skill(&joined);
        let wrong = format!("{joined}\n`wefton status --listjoin-invalid`\n");
        assert!(std::panic::catch_unwind(|| check_handover_skill(&wrong)).is_err());
        let missing = original.replace("wefton status --json", "wefton status");
        assert!(std::panic::catch_unwind(|| check_handover_skill(&missing)).is_err());
    }

    /// Check every `wefton ...` span of a skill text against the catalog,
    /// expanding `a|b` alternations into one command each. Returns how many
    /// commands were checked.
    fn check_skill_spans(text: &str, label: &str) -> usize {
        let mut checked = 0;
        for (index, span) in text.split('`').enumerate() {
            if index % 2 == 0 || !span.starts_with("wefton ") {
                continue;
            }
            if span == "wefton help <command>" {
                continue;
            }
            // `setup fetch` has its own parser (`--check`, `--runtime`,
            // `--actor`, download flags) outside the catalog; its two
            // spans are verified by reading, not here.
            if span.starts_with("wefton setup fetch ") {
                continue;
            }
            for alternative in expand_alternations(span) {
                let words = split_words(&alternative);
                if words.len() == 2 && catalog::route(&words[1]).is_none() {
                    continue;
                }
                check_command(&alternative, label);
                checked += 1;
            }
        }
        checked
    }

    /// One command per `|` branch (`login codex|muse` checks both); words
    /// without a bar stay whole.
    fn expand_alternations(span: &str) -> Vec<String> {
        let mut out = vec![String::new()];
        for word in split_words(span) {
            if word.contains('|') {
                let mut expanded = Vec::new();
                for branch in word.split('|') {
                    let branch: String =
                        branch.chars().filter(|c| !matches!(c, '<' | '>')).collect();
                    for prefix in &out {
                        expanded.push(if prefix.is_empty() {
                            branch.clone()
                        } else {
                            format!("{prefix} {branch}")
                        });
                    }
                }
                out = expanded;
            } else {
                for prefix in &mut out {
                    if prefix.is_empty() {
                        *prefix = word.clone();
                    } else {
                        prefix.push(' ');
                        prefix.push_str(&word);
                    }
                }
            }
        }
        out
    }

    fn check_command(text: &str, route: &str) {
        let words = split_words(text);
        assert_eq!(
            words.first().map(String::as_str),
            Some("wefton"),
            "{route}: {text}"
        );
        let rest = &words[1..];
        let mut matched = None;
        for len in [3, 2, 1] {
            if rest.len() >= len {
                let candidate = rest[..len].join(" ");
                if let Some(spec) = catalog::route(&candidate) {
                    matched = Some((spec, len));
                    break;
                }
            }
        }
        let (spec, used) = matched.unwrap_or_else(|| panic!("{route}: no catalog route in {text}"));
        let mut index = used;
        while index < rest.len() {
            let word = &rest[index];
            if let Some(name) = word.strip_prefix("--") {
                let name = name.split('=').next().unwrap_or_default();
                let flag = spec.flags.iter().find(|flag| flag.name == name);
                assert!(
                    flag.is_some(),
                    "{route}: --{name} is not a flag of {} ({text})",
                    spec.route
                );
                index += 1;
                if flag.is_some_and(|flag| flag.value.is_some()) && !word.contains('=') {
                    index += 1;
                }
            } else {
                index += 1;
            }
        }
    }

    fn split_words(text: &str) -> Vec<String> {
        let mut words = Vec::new();
        let mut current = String::new();
        let mut quoted = false;
        for ch in text.chars() {
            match ch {
                '"' => quoted = !quoted,
                ' ' if !quoted => {
                    if !current.is_empty() {
                        words.push(std::mem::take(&mut current));
                    }
                }
                _ => current.push(ch),
            }
        }
        if !current.is_empty() {
            words.push(current);
        }
        words
    }
}
