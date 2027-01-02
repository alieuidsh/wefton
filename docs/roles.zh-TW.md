# 角色系統（公開）

產品共有六種角色。主控是使用者（或使用者自己的 AI）：僅作為權限與稽核的身分，沒有模型，也沒有提示詞。其餘五種角色以代理身分執行：員工、審查員、研究員、派工員、整合員。權限由隔離後端強制執行（掛載綁定、網路控管、可寫根目錄），絕不只靠提示詞文字。本文件描述程式碼實際執行的內容。用語保持領域中立：交付項目、檢查與工作區，而非僅限程式的術語。

所有譯本中的程式碼識別符與主機行維持英文。

## 角色與權限

| 角色 | 檔案系統 | 工作區 | 網路 | 對話 | 提示詞 | 特殊 |
|---|---|---|---|---|---|---|
| 主控 | 不適用（使用者端） | 不適用（使用者端） | 不適用（使用者端） | 不適用（使用者端） | 無 | 持有 `agent.spawn` 與 `task.close`；開位僅限主控 |
| 員工 | 主機唯讀 | 自己的可寫工作區 | 開啟 | 依情境決定 | worker.md | 持有 `task.report`；結果交付建立者一次 |
| 審查員 | 主機唯讀 | 裁決後即棄的一次性副本 | 開啟 | 強制全新（不接續） | reviewer.md | 持有 `task.verify`；每次審查裁決 PASS 或 FAIL |
| 研究員 | 主機唯讀 | 無 | 開啟 | 依情境決定 | researcher.md | 持有 `task.report`；回覆由主機儲存 |
| 派工員 | 僅自己的派工包（唯讀） | 無 | 開啟 | 依情境決定 | dispatcher.md | 持有 `task.assign`（無 agent.spawn）；指派工作並傳訊既有席位；絕不開位 |
| 整合員 | 主機唯讀 | 無 | 開啟 | 依情境決定 | integrator.md | 無任務授權；只能在有效指派內透過主機驗證的整合請求寫入；絕不審查自己的解決結果 |

每一欄的來源，皆從此原始碼樹讀取：

- filesystem：該角色的隔離摘要值（`crates/session-rules/src/role_context.rs:rights_of`，欄位 `fs`）。由掛載規劃器強制執行（`crates/isolation-rules/src/mount_plan.rs:compute_mounts`）：`/host` 是唯讀的空資料夾，只放專案與主控開放的內容，外加與工作區授權無關的憑證遮罩（`host_masks`：每個家目錄下的 `logins`、`.cargo`、`.codex`、`.ssh`、`auth`、`credentials` 以遮罩目錄處理，憑證檔名以遮罩檔案處理，資料目錄下亦有相同類別）。
- workspace：該角色的隔離摘要值（`role_context.rs:rights_of`，欄位 `workspace`），背後是限制表（`crates/isolation-rules/src/iso_policy.rs:role_limits`，欄位 `work_access`）：員工為 `ReadWrite`，審查員、研究員、派工員與整合員為 `ReadOnly`。規劃器拒絕任何其他組合（`mount_plan.rs:check_grant`；後端僅允許員工以 `rw` 執行，見 `crates/isolation-backends/src/linux_exec.rs` 的角色檢查）。審查員的副本依構造即用即棄：每次指派建立（`crates/review/src/review_copy.rs:create_review_copy`），裁決後到期（`review_record/lifecycle.rs`，以 `CopyRemovalReason::Verdict` 呼叫 `expire_review_copy`），失敗、逾時、取消或關閉時移除（`crates/review/src/review_copy.rs:remove_review_copy`）。整合員需要用自己的模型解決合併衝突，因此和員工一樣需要連到模型；其檔案存取仍為唯讀。
- network：該角色的隔離摘要值（`role_context.rs:rights_of`，欄位 `network`）。所有代理角色（含派工員）都依專案的網路政策（`crates/wefton/src/app_entry/current_policy.rs:facts`，`policy.sandbox.network`），預設為 `full`。在 Linux 上，`none` 代表完全離線（沙盒有自己的空網路命名空間）：模型在網際網路上的代理會失敗；`pi` 透過 wefton 的中繼連線到 API 模型。setup 寫出 `none` 的沙盒設定時會印出這句話，`project open` 會以 `networkNotice` 回傳，派工包的 `rights.network` 也會顯示 `off (project network none: fully offline)`（`crates/contracts/src/platform_policy_records.rs:NetworkMode::NONE_MEANS_OFFLINE`、`crates/sessions/src/session_command/role_pack.rs:project_network_right`）。本版 Windows 沒有網路邊界，所以 `none` 與 `allowlist` 會在 `project open` 時、以及啟動前再次被拒絕，訊息為一行英文接正體中文（`NetworkMode::WINDOWS_FULL_ONLY`；`crates/wefton/src/app_entry/n01_project.rs`、`current_policy.rs:check_network_precondition`、`crates/isolation-backends/src/win_mxc_plan_space.rs:check_network`）：Windows 專案以 `full` 執行。
- 派工員的檔案視野：派工員在自己的派工包資料夾工作，即 `<data-dir>/dispatch-packs/<project>/<agent>`（`crates/foundation/src/core_path_key.rs:dispatch_pack_dir`）。工作階段主機會建立此資料夾，並在每一輪之前寫入該輪的 `pack.md`、`brief.md`，以及角色完整細則 `rules.md`（`crates/sessions/src/session_command/host_launch_inputs.rs:write_dispatch_turn`）。派工包與工作說明也會作為該輪輸入送達；它的提示詞指向 `rules.md`，而不是它在那裡無法執行的指令（`crates/session-rules/src/role_prompts.rs:l2_pointer_line`），因此派工員不需要其他檔案；它的提示詞禁止開啟專案檔案。此資料夾是它唯一的核准根目錄，且為唯讀（`current_policy.rs:agent_workspace`）。在 Linux 上它沒有主機視野：沒有 `/host`、沒有遮罩、沒有程式碼索引掛載，只有掛在 `/work` 的這個資料夾，加上系統資料夾與其執行環境自己的登入與狀態（`crates/wefton/src/app_entry/n01_process.rs:host_masks_apply`、`mount_plan.rs:compute_mounts`）。在 Windows 上，此資料夾是它的工作資料夾與唯一授權的根目錄；但它的受限權杖仍可讀取 `Users` 群組可讀的內容（系統檔案，以及存取清單授予 `Users` 讀取權的磁碟上的資料夾），紅名單除外。使用者的設定檔與資料目錄（其他代理的工作樹）仍然關閉。要關閉其餘部分，需要在受限權杖之上再加應用程式容器檢查：這是本版的平台限制。
- 欠檢：專案政策欠給其他平台的檢查（`integration.owedChecks`、`integration.nonBlockingPlatforms`）不會擋下合併；它會記為欠檢，且只能在該平台執行（`run_owed`）。本版只在 Linux 上執行欠檢，因此欠給 Windows 或 macOS 的檢查會一直保持欠檢紀錄。
- 對話：同一任務會接續對話，包括重做和回答。審查者每次審查都開始新對話。換任務時，派工員可選 `compact` 縮短對話後繼續，或選 `new` 以角色指示與工作說明開始新對話；預設為新對話。主控用 `--context` 和 `context set` 指定的選擇優先於派工員。明確指定 `fresh` 也會給席位一份新的工作副本；舊副本留在原處，並回報它的位置。若廠商無法縮短對話，回合會接續既有對話。用 `context show --agent <id> --task <id>` 查看決策與最後記錄的回合。
- prompt：該角色的內嵌設定檔（`crates/session-rules/src/role_prompts.rs:prompt`），依代理選擇（`role_prompts.rs:profile`）；主控沒有提示詞。檔案：`crates/mods/builtin/roles/worker.md`、`reviewer.md`、`researcher.md`、`dispatcher.md` 的風格文字，加上 `crates/mods/core/roles/` 中不可取代的核心後綴。
- special：各角色授權（`crates/policy-rules/src/rbac.rs:permissions`）：主控持有 `agent.spawn` 與 `task.close`，兩者皆無授予任何代理角色（主控未持有 `task.report`）；員工與研究員持有 `task.report`；審查員持有 `task.verify`；派工員持有 `task.assign` 但無 `agent.spawn`。開位拒絕一切非主控代理行為者（`crates/agents/src/agent_lifecycle/spawn.rs`，`agent_spawn_forbidden`，「only the leader may spawn」）。

「engineer」是員工的隱藏輸入別名：在讀取角色的每個位置（限制表、掛載授權、提示詞選擇、工作階段與服務的角色解析），輸入 `engineer` 都會對應到員工設定檔與員工權限。

員工負責找出相關檔案與相依項目。工單未列出入口檔或路徑時，員工提示詞要求員工在編輯前自行找出這些檔案與相依項目。

行為者的信任模型：`--actor human:<名稱>` 是本機使用者自己的陳述，不是經驗證的身分。資料夾僅限擁有者存取，因此對它執行 wefton 的人就是擁有者，可以任何人類名稱行事；名稱只記入稽核紀錄，不做檢查。未指定行為者時，執行器以 `human:runner` 行事，Linux 與 Windows 皆同。主控代理只有在持有專案的有效主控租約時，才能提出請求、讀取或停止專案的執行器、讓座位退役（`crates/agents/src/agent_registry.rs:live_lease_holder`）；沒有租約的主控會被拒絕，絕不當成人類處理。

主控代理是專案的最高權限：本人能做的事，持有有效租約的主控也能做（`crates/policy-rules/src/lead.rs:may_lead`），只有本人才有的東西除外——輸入密碼或第二因素、貼上金鑰。執行環境清單由 `main` 上的[簽署流程](runtime-list-signing.zh-TW.md)簽署。不可逆的行為（清除資料、解除安裝、第一次把主控權交給代理人）需要明確的確認參數指名該事項。

## Linux 席位限額

席位是留給一個 AI 的工作位置。AI 每次接到指令、開始執行到停止，算一個回合。同一個席位可以接著跑下一個回合。

員工、審查員與研究員預設以相同的低 `CPUWeight`（25）共用 CPU 池。專案的 CPU 與並行設定可依比例調整權重。CPU 池為主機保留兩個邏輯 CPU。在較小的機器上，席位至少可使用四分之一的 CPU，且至少可使用一個 CPU。主機閒置時，單一忙碌席位可使用整個池。多個席位同時忙碌時會共同分配 CPU。在專案沙盒設定 `cpus`，可為席位設置池內的硬配額。

這些席位各有工作項目上限，預設為 `max(1024, 64 × 邏輯 CPU 數)`，最高 8,192。Linux 將執行緒計入工作項目，因此 32 個邏輯 CPU 的機器上，每個席位可有 2,048 個工作項目。此上限可防止程序無限衍生，並為平行建置預留空間。專案沙盒的 `pidsLimit` 可設定為 16 到 8,192，包含比預設值低的數字，並優先於預設。角色專用沙盒設定優先於沙盒的頂層設定。派工員維持 128 個工作項目及一個 CPU 的預設值。

`wefton project limits spaces` 顯示共用 CPU 池、已設定的席位配額，以及工作項目上限。若使用者的 systemd 管理器無法套用 CPU 分享，安裝、診斷與空間指令均會顯示原因。席位仍會在記憶體及工作項目上限下啟動。明確設定的 CPU 配額則必須確認可執行，席位才能啟動。

## 派工員主機行

派工員只檢查工單中的固定欄位和隨附情境包中的固定欄位。派工員提示詞將入口檔視為名稱，接受零到十個，無須開啟檔案。

派工員在自己的回合內用一個指令決定：`wefton dispatch decide --seat <seat> --tier <T0|T1|T2|T3> --review <none|sampled|full> --reviewer <agent|any> [--skills <id>,...] [--context <continue|compact|new>]`、`--return "<reasons>"` 或 `--seats-needed "<role> x<count>[, <role> x<count>]; tier <T0|T1|T2|T3>"`。審查員用 `wefton review verdict pass|fail --reason "<reason>" [--findings <file>]` 給出判定，所有角色都用 `wefton task ask "<question>"` 向主控提問。任務與席位由主機從回合得知；值不對會立刻回答可用的值；回合正常結束時決定才生效（`crates/sessions/src/turn_decision.rs`）。一個回合只決定一次。

下列行是第二種方式，給無法執行指令的程式使用；兩者都有時以指令為準。每次摘要檢查恰用三者其一，由 `crates/contracts/src/dispatch_directives.rs:dispatch_decision_of` 解析（單一有效決策；其餘為 `Malformed`、缺失或歧義）。只有派工員角色可以發出（`crates/service/src/dispatch_directives.rs:dispatch_lines_permitted`）。

```text
DISPATCH t1: seat agent-2; tier T2; review full; reviewer any
```

```text
RETURN t1: the brief has no acceptance checks
```

```text
SEATS_NEEDED t1: worker x2, reviewer x1; tier T2
```

解析器要求的精確語法：`DISPATCH <task-id>: seat <seat>; tier <T0|T1|T2|T3>; review <none|sampled|full>; reviewer <agent|any>`（四個以 `;` 分隔的欄位，每個 `;` 後一個空格）；`RETURN <task-id>: <reasons>`（不可為空，儲存時截斷至 2000 字元）；`SEATS_NEEDED <task-id>: <role> x<count>[, <role> x<count>][; tier <T0|T1|T2|T3>]`（角色為 `engineer`、`worker`、`reviewer`、`researcher`；數量 1 至 32；同一角色不可重複；選填的層級預設採摘要層級，否則 `T2`）。圍欄區塊或引言中的行不生效（`directive_lines.rs`）。回覆同時寫了 `BRIEF: FAIL` 與 `DISPATCH` 時會被拒絕。

主機對每一行的處理（行為者恆為派工員 `agent:<派工員 id>`，絕非主控）：

- DISPATCH：將摘要指派給派工員指定的既有席位——挑選合適席位是派工員的職責（`crates/messages/src/task_lifecycle/dispatch.rs:dispatch_task`）。主機驗證席位存活且屬同一專案（已退役或跨專案席位解析為無），為員工、審查員或研究員且非派工員自己，具名審查員具審查員角色（或為 `any`）。主機以回合啟動時詢問的同一個函式檢查該席位目前能否啟動（`crates/sessions/src/session_command/seat_start.rs:can_seat_start_now`；僅忙碌者照常接受）。若目前無法啟動，主機拒絕該 `DISPATCH`，告知派工員原因並允許同一次檢查內重答一次；第二次仍失敗則將任務退回主控並附上兩次原因。否則主機在任務上記錄層級與審查計畫（`tier`、`reviewPlan`、`dispatchedBy`），並以真實行為者稽核該決策。
- RETURN：摘要未通過，連同理由退回主控（`dispatch.rs:return_task`）：任務轉回建立者，蓋上 `returnedBy`、`returnReasons`、`returnedAt`，以 `task.returned` 稽核，並通知建立者。任務留在主控處。
- SEATS_NEEDED：摘要通過但無合適席位（`dispatch.rs:seats_needed`）：主機以規則路由器（`crates/dispatcher-rules/src/route.rs`）依層級規劃（不採派工員所寫的供應商、模型或等級），在任務紀錄（`seatsNeeded`、`seatsNeededTier`、`seatsNeededProposals`、`seatsNeededAt`）與建立者通知中為每個所需席位附上執行環境、模型、等級、簡短理由與可直接執行的完整 `wefton agent spawn --seat ...` 指令（有其他廠商可啟動時提出跨廠商審查員，否則標明無其他廠商可用；路由器擱置時附上原因與結束時間），並以 `task.seats_needed` 稽核。主機不建立任何席位；任務等待，只有主控能開位。

任務難度會決定預設推理強度和回合時限。模型目錄若沒有層級標籤，未標記的模型一律屬於工作級。

## 依層級自動審查鏈

員工回報送達後，主機先在同一個決策點（`after_report`）套用專案設定 `review.mode`（`projects` 紀錄的 `policy.review.mode`）：未設定或 `standard` 維持下述依層級分流，`t3-only` 通常只審 T3，但改到系統認得的指示檔等受管路徑時，較低層級也會完整審查，`off` 抑制所有任務的審查。因模式被抑制的完成會在交付前寫入 `auto_review.unreviewed` 稽核事件（模式、層級、回報修訂），交付給主控的訊息行寫 `unreviewed (<模式>)`；未知模式會以 `InvalidInput`（原因 `review_mode_invalid`）拒絕，且不交付任何內容。模式變更前已指派的審查不受影響。接著主機依記錄的審查計畫分流（`crates/feature-ports/src/compose/compose_auto_review.rs:after_report`）：`none` 以「review skipped: T0」交付；`sampled` 每 5 份報告審查一次，且修正回合後的每次報告都審查（`crates/messages/src/message_service/sampling.rs:sample_review`：修正回合必審，否則自上次抽樣起第 5 份），其餘以「not sampled」交付；`full` 需要審查員；沒有符合條件的席位時會等待。指派詢問唯一的審查廠商決策（`crates/review-rules/src/review_choice.rs:review_choice`，由 `compose_auto_review.rs:assign_full` 詢問）：有空的另一家廠商審查席位優先，但多樣性為 `off` 時不看廠商，否則等待並通知，或在專案回答 yes 時用同廠商。不同廠商依代理的（執行環境，模型）由唯一的供應商函式判定（`crates/contracts/src/runtime_list/vendor.rs`）：服務多家廠商模型的執行環境以模型為準，供應商不明的代理永不算作另一家廠商；`require` 下的拒絕會指名該代理，且只給出有用的命令：判定仍看席位時給 `agent set-model`，換審查員給 `review assign`，工作者供應商不明時給 `settings set review.diversity prefer` 或由人執行 `review assign --override-diversity`。工作者依其回合實際使用的模型判定，審查員以被挑選時的模型啟動。FAIL 裁決向員工發出一次重作提問，不經過主控（`crates/review/src/review/fix_loop.rs:rework_request`；記錄於 `review_record/lifecycle.rs`，裁決時同時讓副本到期）。PASS 或略過審查時，結果連同檔案恰交付建立者一次（等冪交付鍵 `auto-review:<task>:<revision>:delivery`）。使用者或專案目前的主控可以覆寫審查多樣性（`review_assign/lifecycle.rs`，`require_override_authority`）。

## 工作階段輸入，依序三項

工作階段主機依序組裝角色指示、情境包與目前的任務摘要。

1. 角色指示。Codex 從原生的 `AGENTS.md` 讀取經驗證的 L1，提示詞內提供指引。Muse 在對話開始時直接從提示詞取得 L1。審查員與研究員在第一回合直接收到完整的 L2。派工員從派工包目錄的 `rules.md` 讀取 L2。工作者可用 `wefton context show --role worker` 查看 L2。工作階段主機在 `l1_staging.rs` 套用傳送方式。
2. 角色情境包：由 `crates/sessions/src/session_command/role_pack.rs:build` 建構，經 `role_context.rs:render_pack` 依單一重要性上限渲染（`pack_ceiling_bytes`，預設 49152 位元組；欄位永遠在必讀本文之前且不會被靜默截斷；本文依差異、規格檔、前次裁決、任務順序降級與收合；超過 `inline_cap_chars` 或上限的內容會完整寫入該席位可讀的 `.wefton-inbox/` 或代理掛載狀態目錄，或以 `workerDiffFile` / `git diff <base>..<tip>` 指向完整來源）。每個包皆含角色、專案與代理 id 及上述權限摘要。各角色另加：員工，其工作區路徑、分支與基底、允許的檢查、重作發現；審查員，任務 id、員工回報、作者別名、回報回合所用的執行環境、模型與供應商，以及沙盒內可讀的審查副本路徑、差異範圍、回合數與層級；研究員，主機的報告儲存位置與保留說明；派工員，席位清單（代理、角色、執行期、模型、等級、空閒或忙碌、目前任務 id，以及由回合啟動同一個函式判定之 `CAN START` 或附原因的 `CANNOT`）、主機資源、配額摘要、相似工單槽位與層級規則。
3. 摘要。

`similar_orders` 欄位以 BM25 依目前摘要的相似度排列已結案任務。工作者最多看到三項，派工員最多看到五項。有紀錄時，每項會列出首次審查的裁決與重作次數（`crates/messages/src/similar_orders.rs`）。

## 研究員報告

主機將研究員的回覆儲存在 `<data-dir>/reports/<project>/`。第一份報告使用 `<task>.md`，後續版本依序編號。在沙盒內工作的研究員透過回合送出回覆，情境包會說明主機如何儲存與保留報告。

## 來源

以上每項斷言之後皆標示執行的檔案與函式。

## 提示詞與工具

每個席位的回合都以角色指示與專案備註開頭。如果這些內容沒有變動，前綴卻改變了，`wefton runner status` 會顯示通知。在專案限制中設定 `tokensave.prefix_guard=off`，即可恢復在首回合傳送角色指示的方式。

依角色裁減工具時，wefton 會使用執行環境自己的選項。在 Linux 上，擁有可寫入審查副本的審查員會保留寫入工具（包括 pi 與 Muse），以便進行允許的小幅修復。對唯讀的審查員或研究員，pi 保留讀取與 shell 工具，Muse 則停用透過非 shell 工具寫入工作區的功能。pi 也保留派工員讀取派工規則所需的 shell。在專案限制中設定 `tokensave.pruning=off` 即可關閉這些選項。

若答案不需要 commit，工作者應提供答案，並另起一行寫 `Nothing to commit`。一般 Markdown 強調、清單符號、引號、句末句點和英文字母大小寫不會改變該行的意思。只在句子中提及這句話，或把它放在圍欄程式區塊作為範例，則不算數。

任務仍有排隊中或執行中的審查時，關閉任務需要主控以 `wefton task close <task-id> --force --project <id> --actor <actor> --data-dir <dir>` 確認；該審查可能被捨棄。

在 Linux 上，若工作者的第二次回覆仍無法登記，且工作區乾淨且未變更，主控會收到回覆與 `task close <task-id> --answered` 命令。若工作者在執行命令前再次啟動，請在停止後重試。

代理執行 `wefton` 指令時，如果文字輸出過長，畫面會顯示預覽與暫存資料夾中的完整輸出路徑。直接讀取該檔即可取得全文。
