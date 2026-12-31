# 簽署執行環境清單的修訂

沒有任何人持有簽署金鑰。修訂以一般的檔案變更提出，以程式碼的方式審查，
再由專案在 `main` 上的簽署流程以無金鑰 Sigstore 見證（attestation）簽署，
見證綁定該流程的身分。任何人都能用見證紀錄查驗結果，不需要任何金鑰。

## 提案

請在分支上建立 commit，記錄一個或多個檔案的變更，再以 pull request 送往 `main`：

- `tools/runtime-list/clis.json`——可以簽署哪些廠商列（已審查的發行
  中繼資料；改動它就是改動機器人可以簽署的範圍）。
- `tools/runtime-list/pins.json`——`{"pins": {"<runtime_id>": "<版本>"}}`。
  釘選會在查詢最新版之前先選定一個版本；沒有最新版頻道的 archive 列，
  只會為已釘選的版本發佈。
- `tools/runtime-list/deny.json`——`{"deny": [...]}`。每一項拒絕一個確切的
  候選列，可以是文件中的 deny 物件（`runtime_id`，可選 `version`，可選
  `executable_sha256`），也可以是發佈工具在命令列接受的同格式 deny 字串。

因此清單內容只能經由 `main` 改變。流程絕不從其輸入讀取釘選或 deny 項目。

## 審查

`main` 在合併前需要審查，合併後流程會再檢查一次：

- `candidate` 工作（唯讀）在產品自己的候選探查與 smoke 檢查中執行廠商
  CLI，並寫出未簽署的提案。
- `check` 工作（唯讀）先用產品驗證器驗證目前已發佈的清單，再以**不執行
  廠商程式碼**的方式重新推導每個新增或變更的列：重新下載並檢查證據，
  每一列都必須逐位元組相同。改寫已簽署的列、或 deny 集合與 commit 中的檔案
  不符，都會讓流程停下。
- `main` 與 `runtime-list` 分支禁止強制推送與刪除，已發佈的清單只能前進。

## 簽署

將清單來源的變更合併到 `main`（或每週兩次的排程，或手動以 `force_renew`
觸發）會執行簽署流程，只有這個流程能簽署。推送觸發只監看上述三個清單
來源，因此緊急的 deny 項目合併後會立即簽署，不必等排程：

1. `attest` 取得流程的短期身分，只見證 `check` 工作核准的那份 payload——
   先以雜湊值核對，且該工作中不執行儲存庫中的任何程式。見證隨儲存庫保存，
   簽名寫入公開透明紀錄。
2. `verify` 組出 `{key_id, payload, bundle}`，只有產品驗證器（含發行閘門）
   接受才會通過。
3. `publish` 是唯一可寫入的工作，再核對一次雜湊值，只把那個檔案推送到
   `runtime-list` 分支：`v1/runtime-list.json`，清單唯一的位址。

## 絕不可在 `v1` 發佈的內容

已發行的程式會一直讀取 `v1`，事後無法再更改。它們會略過不認得的部分並使用
其餘內容（每種情況列在 `crates/contracts/src/runtime_list/client.rs`），但下列
任何一項都會讓所有已發行的程式拒絕整份清單：

1. deny 項目含有 `runtime_id`、`version`、`executable_sha256` 以外的鍵，或
   `version` 不是單一確切版本。
2. 已編譯執行環境的政策與編譯內容不同。
3. `schema` 不是 1。新格式使用自己的資料夾（`v2/`），`v1` 繼續簽署。
4. 區塊缺少 `runtime_id`，或缺少有效版本格式的 `min_version`（證據種類是新的
   也一樣），或最低版本比先前低。
5. 同一版本與平台有第二列，卻沒有說明原因的新鍵。

舊程式不可忽略的條件，必須寫成新的 `admission` 或證據種類，不可寫成
`"admission": "signed"` 旁邊的新鍵。

發行版隨後內嵌該分支的清單。要確認使用者拿到的內容，請見[自行驗證清單](#自行驗證清單)。

流程檔絕不可改名或搬移：驗證器固定了它的身分，改名會讓之後的新清單
全部無法通過驗證。

## 已安裝的 wefton 怎麼使用清單

每個發行版都內嵌已簽署的執行環境清單，可離線使用。設定與維護也會檢查 `runtime-list` 分支的[最新清單](https://raw.githubusercontent.com/alieuidsh/wefton/runtime-list/v1/runtime-list.json)。專案的 GitHub Actions 工作流程透過 Sigstore 簽署例行更新並記入公開日誌。wefton 會離線驗證隨附的證明，並在工作流程與 Ed25519 兩種簽署方式之間共用已驗證的最高序號。若需離線更新，請在 setup 使用 `--runtime-list-file <path>`，或透過 `WEFTON_RUNTIME_LIST_URL` 指定其他來源的已簽署清單。Linux 的 `wefton doctor --no-canary` 和 `wefton status --json` 會在 `runtime_list` 顯示來源、序號與 UTC 到期時間，並在到期前 14 天內發出 `runtime_list_expiring`。清單到期後，新的核准會回傳 `runtime_list_expired`。請更新 wefton、在可連線時重跑 setup，或以 `--runtime-list-file` 提供有效的已簽署清單。先前已核准的執行環境仍可啟動。

## 自行驗證清單

專案的 GitHub Actions 工作流程透過 Sigstore 簽署例行清單並記入公開日誌。wefton 會離線驗證隨附的憑證、工作流程身分、DSSE 簽署資料、清單摘要和日誌證明。呼叫端與簽署端必須是同一個指定的 `main` 分支工作流程，且只能由 `schedule`、`workflow_dispatch` 或 `push` 觸發，並使用 GitHub 託管的執行器。

固定的 Ed25519 金鑰仍可簽署清單。兩種格式的新序號相較於已接受的最高序號（首次使用時為內建清單的序號）每次最多增加 1,000。有效期自核發起算，必須大於零且不得超過 90 天。

若要自行驗證工作流程的證明，請在新目錄中執行下列指令，保留清單原始位元組。

```sh
jq -er '.payload' runtime-list.json | base64 --decode > runtime-list.payload.json
jq -e '.bundle' runtime-list.json > bundle.sigstore.json
gh attestation verify runtime-list.payload.json -R alieuidsh/wefton --source-ref refs/heads/main --deny-self-hosted-runners --signer-workflow alieuidsh/wefton/.github/workflows/runtime-list.yml --bundle bundle.sigstore.json
```

使用 GitHub CLI 離線驗證時，請另加 `--custom-trusted-root trusted_root.jsonl`，指定可信的 `gh attestation trusted-root` 匯出檔。wefton 本身只需清單信封。離線驗證無法得知建置後的撤銷資訊。此版本要求 Rekor 公開紀錄，尚未驗證憑證透明度日誌的簽署時間戳記（SCT）。
