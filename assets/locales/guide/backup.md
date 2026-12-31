# 備份與還原

只有本人能用 `--accept-unverified`，並須用 `--actor` 指定本人的身分，例如 `human:you`。還原後的稽核紀錄會留下這次例外。

驗證失敗就停止並詢問使用者。只有本人可以決定是否接受未驗證的備份。請保留還原稽核紀錄。
限 Linux 主機使用者。換成自己的路徑，另行保管金鑰。確認還原資料後才能移除原始資料。路徑須為絕對路徑，金鑰檔須含至少 32 個隨機位元組，例如 `head -c 32 /dev/urandom > backup.key`。
- `wefton backup create --output /home/you/snapshot --key-file /home/you/backup.key` — 變更前建立快照。勿重用目的地。
- `wefton backup verify /home/you/snapshot --key-file /home/you/backup.key` — 還原前檢查完整性。失敗時停止。
- `wefton backup restore /home/you/snapshot --data-dir /home/you/recovered --key-file /home/you/backup.key` — 還原到新目錄。勿覆蓋使用中的資料。

其他 `wefton guide` 主題 — [維護安裝](upkeep.md).
