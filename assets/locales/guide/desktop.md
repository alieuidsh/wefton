# 私人桌面（測試版）

有些程式不提供控制項資訊，或無法讓 AI 核對輸入的文字。重複操作前，請先查看截圖或儲存的檔案。

在 Linux 上，以下指令只能在已啟用私人桌面的工作者回合使用。安裝 doctor 列出的套件後，私人桌面會自動啟用，無須選擇設定版本。它會保留到回合結束，無法存取使用者的桌面。剪貼簿只供本回合使用。執行 `desktop start` 後，可直接啟動其他視窗程式。
- `wefton desktop start --app "python3 'my form.py' --title Demo"` — 開啟表單。首次回覆就有控制項與截圖。程式旗標與加引號的檔名都放在 `--app` 後。
- `wefton desktop tree` — 需要時再更新控制項和數值。同一個控制項仍在時，可繼續使用 e5 或完整參照。
- `wefton desktop find Monday` — 尋找星期欄位，假設它是 e5。
- `wefton desktop batch -` — 從標準輸入送出兩行，先 `e5 type Friday` 再 `click Save`，然後確認結果。最多 24 步，可用 `wait "Save as"`。先看截圖，再從停止的步驟繼續。
- `wefton desktop act e5 click` — 單步也會回傳變更與截圖。可指定參照、座標 40,60 或前景視窗。`e5 type Friday` 在單行欄位會取代內容，其他欄位則在游標處插入。用 `--append` 在末尾追加，或用 `--replace` 取代全部內容。省略參照時會傳送按鍵，請先確認欄位內容再按 Return。另有 key ctrl+a、press Return、double-click、right-click、drag to、scroll、set、select 和 menu "File > Save as"。
- `wefton desktop shot --area 0,0,400,200` — 放大局部，省略 `--area` 可查看全圖。點擊自繪區域用原始座標，避免擷取敏感資訊。
- `wefton desktop stop` — 先儲存工作。不可逆操作需先取得同意。

其他 `wefton guide` 主題 — [閱讀或操作網頁](web.md).
