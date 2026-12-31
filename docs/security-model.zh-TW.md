# Linux 上的 Git 作業

[English](security-model.md)

## 派工前先看工作目錄

一般會另開 Git 副本和分支。要沿用席位，先確認它在哪裡工作。如果直接用你原本的儲存庫，AI 能改動裡面的 `.git`。你下次執行 Git 時，這些變更就可能生效。請先檢查儲存庫設定和 hook。

Git filter 只支援 git-lfs 和 git-crypt。專案若依賴 nbstripout 等其他 filter，不能假設它會照常執行。在 Windows 請用 WSL2，把專案放在 Linux 的檔案系統裡。專案放在 `/mnt/c` 又含有受保護的檔案，wefton 會拒絕開啟專案。

## wefton 如何執行 Git

在 agent 能寫入之前，wefton 準備空資料夾時會停用 Git 的系統與使用者設定、範本、hooks 和檔案系統監看器。wefton 對 agent 可寫入的儲存庫執行 Git 時，會在受限制的環境中執行。請參考[實作](../crates/process/src/host_git.rs)與 [agent 的存取範圍](sandbox.zh-TW.md)。
