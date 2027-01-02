# 檢查下載的發行檔

[English](release-verification.md)

```sh
(cd "$(mktemp -d)" &&
  U=https://github.com/alieuidsh/wefton/releases/latest/download &&
  curl -fsSLO "$U/install.sh" && curl -fsSLO "$U/SHA256SUMS" &&
  sha256sum --check --ignore-missing SHA256SUMS &&
  sh install.sh)
```

這會先依公布的校驗碼核對安裝程式，相符才執行；安裝程式再用同樣方式核對 Linux 壓縮檔。若要指定版本，請把最後一行改為 `sh install.sh --version v0.1.1)`。視需要依提示設定 PATH，再執行 `wefton setup`。

## 安裝前先驗證安裝程式與壓縮檔

如要先驗證，請改用以下步驟。在空資料夾中使用 curl 和 GitHub CLI，填入不含開頭 `v` 的版本號。以下指令會下載發行檔、核對校驗碼，再依發行工作流程與標籤核對三份建置證明。全部通過才會安裝。

```sh
VERSION='<version>' &&
A="wefton-$VERSION-x86_64-unknown-linux-gnu.tar.gz" &&
U="https://github.com/alieuidsh/wefton/releases/download/v$VERSION" &&
for F in SHA256SUMS install.sh runtime-list.json "$A"; do
    curl -q -fsSL --proto '=https' --proto-redir '=https' --max-time 300 --max-filesize 2147483648 -o "$F" "$U/$F" || exit 1
done &&
A_SUM=$(awk -v file="$A" '$2==file || $2=="*"file {print; n++} END {if (n!=1) exit 1}' SHA256SUMS) &&
I_SUM=$(awk -v file=install.sh '$2==file || $2=="*"file {print; n++} END {if (n!=1) exit 1}' SHA256SUMS) &&
R_SUM=$(awk -v file=runtime-list.json '$2==file || $2=="*"file {print; n++} END {if (n!=1) exit 1}' SHA256SUMS) &&
[ "$(printf '%s\n' "$A_SUM" "$I_SUM" "$R_SUM" | wc -l)" -eq 3 ] &&
printf '%s\n' "$A_SUM" "$I_SUM" "$R_SUM" | sha256sum --check --strict - &&
for F in "$A" install.sh runtime-list.json; do
    gh attestation verify "$F" -R alieuidsh/wefton --source-ref "refs/tags/v$VERSION" --deny-self-hosted-runners --signer-workflow alieuidsh/wefton/.github/workflows/release.yml || exit 1
done &&
sh install.sh --archive "$A" --sums SHA256SUMS
```

`<version>` 是你要下載的版本；指定來源標籤後，任何不是從該版本標籤建置的檔案都會驗證失敗。發行壓縮檔、`install.sh` 和 `runtime-list.json` 都必須通過總和檢查與建置證明驗證，才能安裝。

用本機壓縮檔安裝後，請回到 Git 專案目錄，執行 `下一步：` 後的整行指令。如果指令以 `export PATH=` 開頭，裡面已經包含 `wefton setup`。

自行發行的儲存庫擁有者請見[發行檢查清單](release-checklist.md)中的一次性設定。
