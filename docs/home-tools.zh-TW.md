# 家目錄工具（公開）

使用者的家目錄不對代理開放，且保持關閉。但多數開發工具都放在其中：
版本管理器、語言執行環境、套件快取。本文件說明這些位置的唯一表格
（`crates/isolation-backends/src/home_view.rs`，`TOOL_ROWS`）：哪些唯讀進入沙盒、
哪些永不進入，以及哪些專案檔案與命令會要求每一列。

程式識別字與主機行在所有譯文中保持英文。

## 進入與永不進入

每一列：程式與公開套件快取唯讀進入。憑證、權杖、登錄庫可能帶密碼的設定檔、
私人來源永不進入。紅名單在每個放回的資料夾內執行此邊界；表格逐列寫明，
審查者不需閱讀該清單即可看到。

| 列 | 家目錄中的資料夾 | 專案標記 | 命令 | 永不進入 | 廠商文件 |
|---|---|---|---|---|---|
| nvm | `.nvm` | `package.json`、`package-lock.json`、`.nvmrc`、`.node-version` | `node`、`npm`、`npx` | `~/.npmrc`（登錄庫授權）；`~/.npm`（受保護，不放回） | nvm-sh/nvm README：`$NVM_DIR`（預設 `~/.nvm`） |
| volta | `.volta` | `package.json`、`.node-version` | `node`、`npm`、`yarn`、`pnpm`、`volta` | `~/.npmrc` | docs.volta.sh：目錄 |
| fnm | `.fnm`、`.local/share/fnm` | `package.json`、`.nvmrc`、`.node-version` | `node`、`npm`、`fnm` | `~/.npmrc` | Schniz/fnm 手冊：基底目錄 |
| bun | `.bun`、`.cache/bun` | `package.json`、`bun.lockb`、`bunfig.toml` | `bun` | 帶登錄庫授權的 `bunfig.toml` | bun.sh/docs：安裝、快取 |
| deno | `.deno`、`.cache/deno` | `deno.json`、`deno.jsonc`、`deno.lock` | `deno` | 授權權杖在環境變數，不在檔案 | docs.deno.com：`DENO_DIR`、安裝 |
| pnpm | `.local/share/pnpm`、`.cache/pnpm` | `package.json`、`pnpm-lock.yaml`、`pnpm-workspace.yaml` | `pnpm`、`pnpx` | `~/.npmrc` | pnpm.io：store 路徑、全域套件 |
| pyenv | `.pyenv`、`.local/lib`、`.cache/pip` | `pyproject.toml`、`setup.py`、`setup.cfg`、`requirements.txt`、`Pipfile`、`poetry.lock`、`uv.lock`、`.python-version` | `python`、`python3`、`pip`、`pip3`、`pyenv` | `~/.pypirc`；帶索引密碼的 `pip.conf` | pyenv README：`$(pyenv root)`；pip 使用者站台與快取隨 Python 列進入 |
| uv | `.local/share/uv`、`.cache/uv`、`.local/lib`、`.cache/pip` | `pyproject.toml`、`uv.lock`、`.python-version`、`requirements.txt` | `uv`、`uvx` | `~/.local/share/uv/credentials`；帶憑證的 `uv.toml` | docs.astral.sh/uv：tools、cache；pip 使用者站台與快取隨 Python 列進入 |
| pipx | `.local/share/pipx`、`.local/lib`、`.cache/pip` | `pyproject.toml`、`requirements.txt` | `pipx` | shims 在 `~/.local/bin`（見 localbin） | pipx.pypa.io：venvs、shims；pip 使用者站台與快取隨 Python 列進入 |
| conda | `miniconda3`、`anaconda3`、`miniforge3`、`mambaforge` | `environment.yml`、`environment.yaml`、`conda-lock.yml` | `conda`、`mamba`、`micromamba` | 帶授權的 `~/.condarc`；`~/.conda`（受保護） | docs.conda.io：安裝前綴、pkgs 快取 |
| go | `go/bin`、`go/pkg`、`.local/go` | `go.mod`、`go.sum`、`go.work` | `go`、`gofmt` | 帶代理授權的 `~/.config/go/env`；`~/.netrc` | go.dev/doc：`GOPATH`、模組快取、`GOROOT` |
| rust | （投影，不放回） | `Cargo.toml`、`Cargo.lock` | `cargo`、`rustc` | `~/.cargo/config.toml`、`credentials.toml`；其餘 `~/.cargo` | rustup.rs；cargo book；`linux_rust_toolchain.rs` |
| asdf | `.asdf` | `.tool-versions` | `asdf` | `~/.asdfrc` 無憑證 | asdf-vm.com：`$ASDF_DATA_DIR` |
| mise | `.local/share/mise`、`.cache/mise` | `.mise.toml`、`mise.toml`、`.tool-versions` | `mise` | 帶 env 權杖的 `~/.config/mise/config.toml`（不放回） | mise.jdx.dev：目錄 |
| sdkman | `.sdkman` | `.sdkmanrc`、`pom.xml`、`build.gradle`、`build.gradle.kts` | `sdk`、`java`、`javac`、`mvn`、`gradle` | 設定無憑證 | sdkman.io：candidates |
| jenv | `.jenv` | `.java-version`、`pom.xml` | `jenv`、`java` | 僅版本與 shims | jenv.be |
| rbenv | `.rbenv` | `.ruby-version`、`Gemfile`、`Gemfile.lock`、`*.gemspec` | `rbenv`、`ruby`、`gem`、`bundle`、`bundler` | `~/.gem/credentials`；帶授權的 `.bundle/config` | rbenv README |
| rvm | `.rvm` | `.ruby-version`、`.ruby-gemset`、`Gemfile`、`Gemfile.lock` | `rvm`、`ruby`、`gem` | `~/.gem/credentials` | rvm.io：rubies、wrappers |
| dotnet | `.dotnet`、`.nuget/packages` | `global.json`、`*.csproj`、`*.fsproj`、`*.sln` | `dotnet`、`nuget` | 帶密碼的 `nuget.config` | learn.microsoft.com/dotnet；NuGet 資料夾 |
| java | `.m2/repository`、`.gradle/caches` | `pom.xml`、`build.gradle`、`build.gradle.kts`、`.sdkmanrc`、`.java-version` | `mvn`、`gradle`、`java`、`javac`、`kotlinc` | 帶密碼的 `~/.m2/settings.xml`；`~/.gradle/gradle.properties`；`~/.gradle/init.d` | maven.apache.org；gradle.org |
| localbin | `.local/bin`、`bin` | （隨任一其他列，或指令稿指名其中命令時適用） | （其中找到的任一命令） | 連結僅跟隨到表列自身的程式或一個獲准的一般檔案，永不跟隨到資料夾 | XDG Base Directory；FHS |

Rust 是無資料夾的一列：啟動時自行投影其工具鏈與公開 crate 快取
（`crates/isolation-backends/src/linux_rust_toolchain.rs`），不含其餘
`~/.cargo`。不加入 `~/.cargo/bin`；`cargo` 與 `rustc` 來自投影的工具鏈。

## 哪些列適用

看專案用什麼，而非僅猜語言：

- 專案或其直接子目錄中的標記檔（見上表），
- 其 `package.json` 指令稿與根目錄 shell 指令稿的第一個字（故 `deno test`
  即使無 `deno.json` 也會要求 deno），
- 其檢查命令的第一個字（`project open` 時取自專案的檢查）。

## 代理看到什麼

家目錄永不為工具而掛載。一列帶來的東西，wefton 複製到自己的資料目錄
（`<資料目錄>/home-tools/<列>/<指紋>/`，事後唯讀），只掛載該副本，唯讀，
位於 wefton 的唯一客位 `/opt/wefton/tools/<列>/…`（例如
`/opt/wefton/tools/nvm/.nvm`），工作者、審查者、研究者、整合者與檢查皆同。
調度者一無所得：它沒有主機視圖。每次啟動各得一個專用 bin 資料夾
`/opt/wefton/tools/bin`，其項目指向各客位，故絕對連結與 pipx、uv、nvm 的
shims 照常運作；目標未進入的項目會被略過並指名。`PATH` 在一處組合一次：
該 bin 資料夾排在 wefton 自身命令、廠商命令與投影工具鏈之後，家目錄工具
永不遮蔽 wefton 的命令。主控開放的資料夾仍是掛載，回合在 `/host` 下以
唯讀看到，如前；檢查將其掛載於 `/opt/wefton/tools/opened/<編號>`。

應評判者在複製時由一個函式一次評判完畢：每個檔案按解析連結後的真實路徑；
只收正規檔案、資料夾，以及留在副本樹內的連結（改為相對連結）；向外指的
連結，目標是獲准的程式就複製成檔案，否則略過並指名；永不收 sockets、
pipes、裝置檔，永不收 wefton 資料目錄內的東西，永不帶 set-uid 位元。啟動時
按來源的廉價指紋（該列自己的上層、紅名單、表格）判斷副本是否仍有效；若否，
在舊副本旁建新的再切換。超過大小限制的列（單列 512 MiB，全部合計 1 GiB）
會被略過並指名：複製前先量大小，太大的答案會記住直到來源改變，主控會
得知一次哪個資料夾太大、多大、限制多少，以及提高限制的命令
（`WEFTON_HOME_TOOLS_MAX_ROW_MB`／`WEFTON_HOME_TOOLS_MAX_STORE_MB`）。
`home open` 仍是掛載，每次啟動重新評判，故事後被換掉的
連結或長大的紅名單會將其擋下。只有資料夾或一般檔案能開放。已開放資料夾中的 socket、
管道與裝置會像機密一樣被遮住，專案中執行中程式的 socket 也是。搜尋在啟動時進行：
沙盒執行期間，你的程式才在已開放資料夾或專案裡建立的東西，在下次啟動之前都看得到。
30 秒內無法搜尋完畢、或需要遮住的內容多到放不下的資料夾，不會進入該次啟動；主控會
得知一次，代理則會讀到該資料夾不在。

不在表內、或放不下（受保護、太大）者按事實指名，永不緘默、永不氾濫：專案的
檢查與指令稿的第一個字中，在沙盒實際所得 `PATH` 上找不到者。系統工具按解析
連結後計算（`/usr/bin/python3` 算有，不算缺）；被拒或太大的列照實說，永不說
「未安裝」。主控在專案開啟時與每個專案及變更的第一回合各得一次通知，附帶
恰好開放該資料夾的命令（`wefton home open <資料夾> --project <id>`）以及代理
之後看到什麼；代理在第一則訊息中得知缺哪些工具。

`wefton doctor` 與 `project open` 只回答已安裝的列：已放回，或為何沒有。審查者
看到與該專案工作者相同的工具；檢查在同一客位以名稱執行相同的工具。

## 家目錄以外的工具

沙盒裡有 `/usr`、`/bin`、`/sbin`、`/lib*`，而 `/etc` 只有程式需要的部分（名稱、
解析器、憑證、函式庫、時區、字型，以及 Java、Python、Maven、R、TeX 的設定）。
什麼都不做就能得到：

| 你使用 | 在常見位置 | 什麼都不做時 |
|---|---|---|
| Node | 發行版套件、`/usr/local`、nvm、volta、fnm | 可用 |
| Rust | rustup | 可用 |
| Python | 發行版套件、`/usr/local`、pyenv、uv、家目錄中的 conda | 可用 |
| Java | `/usr/lib/jvm`、sdkman | 可用 |
| CUDA 編譯器與函式庫 | `/usr/local/cuda`、發行版套件 | `nvcc` 可用；沙盒中沒有顯示卡 |
| `/opt/<工具>`、`/snap/<工具>` 或 Nix store 中的工具 | 由專案自己的命令找到 | 新專案由 `project open` 開放，回合中位於原路徑 |
| snap 自己的命令（`/snap/bin/...`） | 需要 snap 服務 | 不可用：請開放該 snap 的資料夾或安裝套件 |
| 其他磁碟上的任何東西 | `/mnt`、`/media`、`/srv` | `wefton home open <路徑>` |

## 開放路徑

`wefton home open <路徑> --project <id>` 以唯讀方式為專案開放這台電腦任何位置的
一個檔案或資料夾：只需一次，適用每個席位與回合，直到 `wefton home close`。清單
存放在 wefton 的資料目錄；專案內的檔案永不被當成清單讀取，代理也無法更改。永不
開放：`/`、整個家目錄或包含家目錄的資料夾、`/dev`、`/proc`、`/run`、`/sys`、
`/tmp`、wefton 的資料目錄，以及保護清單上的內容。保護清單在已開放的資料夾內仍然
有效，對備份磁碟上的家目錄副本亦然。

專案檔案所指名的外部內容（連結、路徑相依、資料夾）只會提議，不會開放：那些名稱
由專案的作者所寫。`project open` 與 `wefton home list` 會列出，
`wefton home open --proposed [--only <路徑,路徑>] --project <id>` 則予以開放。你開放的
內容可被能連網的代理讀取。

已開放的資料夾若不在 `/opt`、`/snap`、`/nix` 之下，在回合中位於 `/host/<路徑>`，而非
原路徑。以原路徑指名它的建置（Cargo 的 path 相依、`package.json` 的 `file:`）會找不到
它：代理與主控都會得知，並看到把該資料夾放進專案的命令。

## 不變的保證

客位的每一列掛載都是資料目錄中的評判後副本，而非家目錄路徑；每一列資料夾
都是專案所用之列的程式或公開快取（Node 專案不帶 Python 使用者站台與 pip
快取）；憑證、權杖、帶密碼的設定與私人來源留在外面，指向受拒資料夾的連結
什麼都不帶來，副本建成後再改動家目錄的工具檔，沙盒所見不變。
