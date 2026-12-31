# The wefton browser (`wefton browser open`)

The browser opens web pages and local files for a person or an agent to
read and click. This page says which engine runs, what a person may
open, what a local page may load, what the browser does not promise,
and how to open a project that needs more.

## The engine

The released program has its browser engine built in and always uses
it, on the host as in a sandbox; nothing is downloaded. A build
without the built-in engine downloads `chrome-headless-shell` on first
use — but never silently: it first names the download (about 90 MB to
download, about 243 MB unpacked, where it lands, where it comes from)
and asks the person. Only the person can answer yes; an agent can never
approve it for them.

The downloaded engine needs three system libraries that a fresh Ubuntu
does not install:

```sh
sudo apt update && sudo apt install libnss3 libnspr4 libasound2t64
```

(On Debian 12 and Ubuntu 22.04 the last one is `libasound2`.) Without
them the open names the missing libraries instead of timing out.

## Opening local pages and project files

A person whose project allows the full network opens this machine's
own pages beside public ones: `http://127.0.0.1:8000/` (or any
loopback address) and files of the project folder,
`file:///home/name/projects/shop/page.html`. A file outside the
project folder and the browser's space is refused, and a file on the
protected list stays refused; each refusal names its reason. The
project is the `--project` flag, or the folder the command runs in.

## What a local page may load

A page opened from a `file:` address loads, for showing, what stands in
its own text: its scripts, modules, style sheets, images and fonts below
the work folder. A local file loads only as what it is: scripts and
modules end in `.js`, `.mjs` or `.cjs`, style sheets in `.css`, images
and fonts match their first bytes. Anything else is refused.

A frame of a local page loads no `file:` address at all — no script,
module, style, image or font, whether the frame is srcdoc, about:blank,
blob: or data:. Whoever names a local file must itself be the local
page or a local file: only the page's own text, the text of a module
whose own address is `file:`, or the text of a style sheet whose own
address is `file:` may name one. A module or style sheet from `http(s)`
never pulls one in — not through a static import, not through `@import`,
not through `url()` for a font or an image (a style sheet that is not
a local file loses those addresses before it is installed, keeping its
other rules). A redirect into a `file:` address is refused always, for
every kind of load. A picture inside an SVG picture follows the same
rule: an SVG from the web paints no local file into the screenshot,
and only an SVG of the opened folder paints the folder's own pictures.
An import map names local files only when it stands in the page's own
text; one that a script puts in or changes names none.

A script or style that is inserted while the page runs and names a
`file:` address is refused, always — even the page's own files — with
its `error` event and this sentence: "a local file cannot be loaded by
a script of a local page; put the tag into the page or open the page
through a local web server". Nothing of the file's text goes anywhere.
The same holds for `document.write`, `innerHTML`, `insertAdjacentHTML`,
a cloned or moved script element, a worker and `import()`: each counts
as inserted. A script or style from `http(s)`, such as a library of a
CDN, loads as on a web page.

A local page has no frame with an address at all: a frame, and any
fetch of a `file:` address into a script, is refused with a sentence
that says what to do instead.

## What the browser does not promise

The engine never had a border between web origins: a script of one web
origin can read the text of a script or style sheet of another origin
that the page loads.

Sign in only to a site you run on this machine for development, with a test account made for it. Never a real account, never on a public site. Never enter other secrets, tokens or keys.

In a worker turn, use `browser open` once, sign in with `act`, then use `snap` and `act` to follow links. A new `open` loses the session even with `--keep`.

## A project that needs more

If a local project needs what the rules above refuse — loading files
while it runs, frames with addresses, fetching local data into a
script — serve the folder through a local web server and open the
`http://127.0.0.1:port/` address instead. Then the page is a web page,
and the local-file rules above do not apply. For example, from the
project folder:

```sh
python3 -m http.server 8000
```

then `wefton browser open http://127.0.0.1:8000/`.

## 正體中文

瀏覽器為人員或代理開啟網頁與本機檔案，供其閱讀與點選。

## 引擎

正式發行的程式已內建瀏覽器引擎，在主機與沙盒中一律使用它，不會下
載任何東西。沒有內建引擎的版本會在首次使用時下載
`chrome-headless-shell`——但絕不靜默下載：它會先說出下載內容（下載
約 90 MB、解開約 243 MB、放在哪裡、從哪裡來），再詢問本人。只有本
人能回答同意；代理絕不能代為同意。

下載來的引擎需要三個全新 Ubuntu 不會安裝的系統函式庫：

```sh
sudo apt update && sudo apt install libnss3 libnspr4 libasound2t64
```

（Debian 12 與 Ubuntu 22.04 最後一個是 `libasound2`。）缺少它們時，
開啟會直接說出缺少哪些函式庫，而不會靜默逾時。

## 開啟本機頁面與專案檔案

專案允許完整網路的人員，除了公開頁面，也能開啟本機自己的頁面：
`http://127.0.0.1:8000/`（或任何 loopback 位址），以及專案資料夾中
的檔案 `file:///home/name/projects/shop/page.html`。不在專案資料夾
與瀏覽器空間內的檔案會被拒絕，受保護清單上的檔案維持拒絕；每次拒
絕都會說出原因。專案是指 `--project` 旗標，或執行指令所在的目錄。

本機（`file:`）頁面只能載入寫在自己文字中的東西：工作目錄下的
script、模組、樣式表、圖片與字型。本機檔案只能以其本來面目載入：
script 與模組須為 `.js`、`.mjs` 或 `.cjs`，樣式表須為 `.css`，圖片
與字型須以該格式的開頭位元組起始；其餘一律拒絕。

本機頁面的 frame 完全不能載入 `file:` 位址——script、模組、樣式、
圖片、字型都不行，不論該 frame 是 srcdoc、about:blank、blob: 或
data:。指名本機檔案者，自己必須是本機頁面或本機檔案：只有頁面
自己的文字、位址本身就是 `file:` 的模組文字，或位址本身就是
`file:` 的樣式表文字，才能指名。來自 `http(s)` 的模組或樣式表永遠
拉不進本機檔案——靜態 import 不行、`@import` 不行，字型或圖片的
`url()` 也不行（非本機檔案的樣式表會在安裝前去掉那些位址，其餘
規則保留）。重新導向至 `file:` 位址一律拒絕，不分載入種類。SVG
圖片裡的圖片遵守同樣的規則：來自 web 的 SVG 不會把本機檔案畫進截
圖，只有已開啟目錄的 SVG 才能畫該目錄自己的圖片。import map 只有
站在頁面自己文字中時才能指名本機檔案；由 script 插入或修改的，一
個都不能指名。

頁面執行中才插入、且位址為 `file:` 的 script 或樣式一律拒絕——即使
是頁面自己的檔案——並觸發其 `error` 事件，附上一句說明；檔案的文字
不會流向任何地方。`document.write`、`innerHTML`、
`insertAdjacentHTML`、複製或搬移的 script 元素、worker 與 `import()`
都算插入。本機頁面沒有帶位址的 frame，也不能把 `file:` 位址讀進
script。來自 `http(s)` 的 script 或樣式（例如 CDN 函式庫）則照常載入。

瀏覽器在 web 來源之間沒有邊界：在此瀏覽器中，一個 web 來源的 script
讀得到頁面載入的另一個來源的 script 或樣式文字。

只能登入自己在這台機器上執行的開發網站，並使用專為該站建立的測試帳號。絕不要使用真實帳號，也不要登入公開網站。勿輸入其他機密、token 或金鑰。

工作代理在同一回合只用一次 `browser open`，用 `act` 登入後，以 `snap` 取得新快照，再用 `act` 點連結。再次 `open` 即使加上 `--keep` 也會失去登入狀態。

若本機專案需要上述規則拒絕的東西，請在專案目錄用本機 web 伺服器伺
服，再開啟 `http://127.0.0.1:port/` 位址；此時它是 web 頁面，不受本
機檔案規則限制。例如：

```sh
python3 -m http.server 8000
```

再執行 `wefton browser open http://127.0.0.1:8000/`。
