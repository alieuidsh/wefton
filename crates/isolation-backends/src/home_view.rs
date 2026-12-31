//! What of this computer a sandbox gets besides the system folders: the project,
//! what the leader opened ([`judge_opening`], anywhere on the disk) and copies of
//! the home tools the project uses. The red list still applies inside them.
//!
//! The ONE table of home tools ([`TOOL_ROWS`]): where the usual managers keep
//! their programs and public caches, which project files and commands ask for
//! each row, what never comes in, and where the vendor documents the layout.
//! A row applies when the PROJECT uses it (its markers, its check commands,
//! its scripts' first words), never by language guess alone. What is not in
//! the table, or does not fit (protected, too large), is named to the leader
//! with `wefton home open <folder>`; see `toolchain_notice` and `doctor`.
//!
//! The home is never mounted for tools. What a table row brings, wefton copies
//! into its own data folder ([`STORE_DIR`]`/<row>/<fingerprint>/`) and mounts
//! only that copy, read-only, at one guest place of wefton,
//! [`GUEST_TOOLS`]`/<row>/...`, the same for a worker, a reviewer, a
//! researcher, an integrator and a check (the dispatcher gets none: it has no
//! host view). What is judged, is judged once, while it is copied, by one
//! function ([`may_come_in`], with the data folder and the red list as
//! required arguments): every file by its real path after links; only regular
//! files, folders, and links that stay inside the copied tree (made relative);
//! a link that leads out stays a link when its target is a program the
//! sandbox sees at the same path, becomes a copied file when its target is
//! an admitted program in the home, else it is left out and named; never
//! sockets, pipes, devices, never anything inside wefton's data folder,
//! never set-uid bits. Tools count against the row limit; caches are counted
//! apart, and what does not fit is skipped and named once.
//!
//! A cheap fingerprint of the source (the row's own top levels, the red list,
//! the table, and every cache's summary) decides at a launch whether the copy
//! is still right; if not, a new copy is built beside the old one, then the
//! switch; running sandboxes keep the old one through their mounts. Old
//! copies go with the size limits
//! ([`MAX_ROW_COPY_BYTES`], [`MAX_STORE_BYTES`]); a row above the limit is
//! left out and named. Each launch gets a private bin folder ([`GUEST_BIN`])
//! whose entries point at the guest places, so absolute links and the shims
//! of pipx, uv and nvm work; an entry whose target does not come in is left
//! out and named.
//!
//! `home open` is another matter and stays a mount: at every launch the opened
//! path is judged again with the same function, from what stands there now
//! (links swapped later, a red list that grew). Nothing is remembered
//! between two starts.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use wefton_foundation::core_error::{JsonNumber, JsonValue};

/// The note at the top of `/host`.
pub const NOTE_NAME: &str = "WEFTON-HOME.txt";

pub const NOTE: &str = "\
Only what is needed stands here, read-only: the project and the folders your\n\
leader opened. Nothing else of this computer is in the sandbox. If a file or\n\
folder is missing, tell your leader its full path (the leader runs:\n\
wefton home open <path>).\n\
\n\
這裡只有需要的內容（唯讀）：專案，以及負責人開放的資料夾。這台電腦的其他內容都不在\n\
沙盒裡。若缺少檔案或資料夾，請把完整路徑告訴負責人（負責人執行：\n\
wefton home open <路徑>）。\n";

/// Program folders outside `/usr/bin` that are in every sandbox with `/usr`.
const LOCAL_BINS: [&str; 3] = ["/usr/local/bin", "/usr/local/go/bin", "/usr/local/cuda/bin"];

/// Where tool chains stand outside the home and outside `/usr`, one folder each.
/// An opened folder below one of [`TOOL_ROOTS`] also stands at its own path in a
/// turn: programs there name their own folder.
const TOOL_ROOTS: [&str; 3] = ["/opt", "/snap", "/nix"];

/// Whether an opened path stands at its own path in a turn, not only under
/// `/host`.
pub fn has_own_place(path: &Path) -> bool {
    TOOL_ROOTS.iter().any(|root| path.starts_with(root))
        && !path.starts_with("/opt/wefton")
        && !Path::new("/opt/wefton").starts_with(path)
}

/// The folder to open for `name` when it is installed below [`TOOL_ROOTS`]:
/// `/opt/<tool>`, the current revision of a snap, or the whole Nix store
/// (its programs need each other).
pub fn tool_root_of(name: &str) -> Option<PathBuf> {
    entry_name(name)?;
    let holds = |folder: &Path| {
        is_executable(&folder.join("bin").join(name)) || is_executable(&folder.join(name))
    };
    if holds(Path::new("/nix/var/nix/profiles/default")) {
        return Some("/nix/store".into());
    }
    let below = |root: &str, inner: &str| {
        let mut folders: Vec<PathBuf> = std::fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .take(256)
            .filter_map(|entry| entry.path().join(inner).canonicalize().ok())
            .filter(|folder| folder.starts_with(root) && folder != Path::new(root))
            .filter(|folder| !folder.starts_with("/opt/wefton") && holds(folder))
            .collect();
        folders.sort();
        folders.pop()
    };
    below("/opt", "").or_else(|| below("/snap", "current"))
}

/// One row of the home tools table.
pub struct ToolRow {
    /// Short id, used in `doctor` and `project open` answers.
    pub id: &'static str,
    /// Home-relative folders that come in read-only: programs and public caches.
    pub folders: &'static [&'static str],
    /// Home-relative folders among them that are caches: counted apart from
    /// the row's tools against their own budget, and skipped (and named)
    /// when they do not fit, so a big cache never refuses the interpreter.
    pub caches: &'static [&'static str],
    /// Project files that ask for this row (in the project or a direct subdir;
    /// a `*.ext` entry matches any file with that extension).
    pub markers: &'static [&'static str],
    /// Commands (first words of checks and scripts) that ask for this row.
    pub commands: &'static [&'static str],
    /// What never comes in: credentials, tokens, configs whose registries may
    /// carry a password, private sources. Enforced by the red list; named here
    /// so a reviewer sees the boundary without reading that list.
    pub never: &'static [&'static str],
    /// Where the vendor documents these locations.
    pub doc: &'static str,
}

/// The ONE table. Rust is a row with no folders: a launch projects its
/// toolchain and public crate cache on its own (see `linux_rust_toolchain`),
/// without the rest of `.cargo`.
pub const TOOL_ROWS: &[ToolRow] = &[
    ToolRow {
        id: "nvm",
        folders: &[".nvm"],
        caches: &[],
        markers: &[
            "package.json",
            "package-lock.json",
            ".nvmrc",
            ".node-version",
        ],
        commands: &["node", "npm", "npx"],
        never: &[
            "~/.npmrc (registry auth, F **/.npmrc)",
            "~/.npm (npm cache: protected, not put back)",
        ],
        doc: "nvm-sh/nvm README: $NVM_DIR (default ~/.nvm); versions in versions/node/vX.Y.Z/bin",
    },
    ToolRow {
        id: "volta",
        folders: &[".volta"],
        caches: &[],
        markers: &["package.json", ".node-version"],
        commands: &["node", "npm", "yarn", "pnpm", "volta"],
        never: &["~/.npmrc (registry auth, F **/.npmrc)"],
        doc: "docs.volta.sh: ~/.volta/tools/image, shims in ~/.volta/bin",
    },
    ToolRow {
        id: "fnm",
        folders: &[".fnm", ".local/share/fnm"],
        caches: &[],
        markers: &["package.json", ".nvmrc", ".node-version"],
        commands: &["node", "npm", "fnm"],
        never: &["~/.npmrc (registry auth, F **/.npmrc)"],
        doc: "Schniz/fnm manual: base dir ~/.fnm (or $XDG_DATA_HOME/fnm); versions in node-versions/",
    },
    ToolRow {
        id: "bun",
        folders: &[".bun", ".cache/bun"],
        caches: &[".cache/bun"],
        markers: &["package.json", "bun.lockb", "bunfig.toml"],
        commands: &["bun"],
        never: &["bunfig.toml with [install] registry auth (F **/bunfig.toml)"],
        doc: "bun.sh/docs/installation and pm/cache: binary in ~/.bun/bin, cache in ~/.bun/install/cache",
    },
    ToolRow {
        id: "deno",
        folders: &[".deno", ".cache/deno"],
        caches: &[".cache/deno"],
        markers: &["deno.json", "deno.jsonc", "deno.lock"],
        commands: &["deno"],
        never: &["DENO_AUTH_TOKENS lives in the environment, not in files"],
        doc: "docs.deno.com/runtime/reference/cli/env_variables (DENO_DIR, default ~/.cache/deno) and installation (~/.deno/bin)",
    },
    ToolRow {
        id: "pnpm",
        folders: &[".local/share/pnpm", ".cache/pnpm"],
        caches: &[".cache/pnpm", ".local/share/pnpm/store"],
        markers: &["package.json", "pnpm-lock.yaml", "pnpm-workspace.yaml"],
        commands: &["pnpm", "pnpx"],
        never: &["~/.npmrc (registry auth, F **/.npmrc)"],
        doc: "pnpm.io/settings (store-dir, global-dir) and pnpm.io/cli/store: store under ~/.local/share/pnpm/store on Linux",
    },
    ToolRow {
        id: "pyenv",
        folders: &[".pyenv", ".local/lib", ".cache/pip"],
        caches: &[".cache/pip"],
        markers: &[
            "pyproject.toml",
            "setup.py",
            "setup.cfg",
            "requirements.txt",
            "Pipfile",
            "poetry.lock",
            "uv.lock",
            ".python-version",
        ],
        commands: &["python", "python3", "pip", "pip3", "pyenv"],
        never: &[
            "~/.pypirc (PyPI tokens, F)",
            "~/.config/pip/pip.conf with index-user:pass (F)",
        ],
        doc: "pyenv README (github.com/pyenv/pyenv): $(pyenv root), default ~/.pyenv; versions in versions/X.Y.Z/bin; pip user site in ~/.local/lib and cache in ~/.cache/pip (pip.pypa.io) come with the Python rows",
    },
    ToolRow {
        id: "uv",
        folders: &[".local/share/uv", ".cache/uv", ".local/lib", ".cache/pip"],
        caches: &[".cache/uv", ".cache/pip"],
        markers: &[
            "pyproject.toml",
            "uv.lock",
            ".python-version",
            "requirements.txt",
        ],
        commands: &["uv", "uvx"],
        never: &[
            "~/.local/share/uv/credentials (D)",
            "uv.toml with [[index]] credentials",
        ],
        doc: "docs.astral.sh/uv/concepts/tools (tools in $XDG_DATA_HOME/uv/tools) and cache (default $XDG_CACHE_HOME/uv); pip user site in ~/.local/lib and cache in ~/.cache/pip come with the Python rows",
    },
    ToolRow {
        id: "pipx",
        folders: &[".local/share/pipx", ".local/lib", ".cache/pip"],
        caches: &[".cache/pip"],
        markers: &["pyproject.toml", "requirements.txt"],
        commands: &["pipx"],
        never: &["shims live in ~/.local/bin (see localbin row)"],
        doc: "pipx.pypa.io: venvs in ~/.local/share/pipx/venvs, shims in ~/.local/bin; pip user site in ~/.local/lib and cache in ~/.cache/pip come with the Python rows",
    },
    ToolRow {
        id: "conda",
        folders: &["miniconda3", "anaconda3", "miniforge3", "mambaforge"],
        caches: &[
            "miniconda3/pkgs",
            "anaconda3/pkgs",
            "miniforge3/pkgs",
            "mambaforge/pkgs",
        ],
        markers: &["environment.yml", "environment.yaml", "conda-lock.yml"],
        commands: &["conda", "mamba", "micromamba"],
        never: &[
            "~/.condarc (channels with auth, tokens, F)",
            "~/.conda (protected, not put back)",
        ],
        doc: "docs.conda.io: default prefix ~/miniconda3 or ~/anaconda3; pkgs cache in <prefix>/pkgs",
    },
    ToolRow {
        id: "go",
        folders: &["go/bin", "go/pkg", ".local/go"],
        caches: &["go/pkg"],
        markers: &["go.mod", "go.sum", "go.work"],
        commands: &["go", "gofmt"],
        never: &[
            "~/.config/go/env with GOPROXY/GOSUMDB auth (F)",
            "~/.netrc for private modules (F)",
        ],
        doc: "go.dev/doc/gopath (GOPATH, default ~/go; bins in bin/, module cache in pkg/mod/) and cmd/go (GOROOT)",
    },
    ToolRow {
        id: "rust",
        folders: &[],
        caches: &[],
        markers: &["Cargo.toml", "Cargo.lock"],
        commands: &["cargo", "rustc"],
        never: &[
            "~/.cargo/config.toml and credentials.toml (F $CARGO_HOME/*)",
            "the rest of ~/.cargo (never projected)",
        ],
        doc: "rustup.rs and doc.rust-lang.org/cargo: ~/.rustup/toolchains plus the public sparse index and crate archives only (see linux_rust_toolchain.rs)",
    },
    ToolRow {
        id: "asdf",
        folders: &[".asdf"],
        caches: &[],
        markers: &[".tool-versions"],
        commands: &["asdf"],
        never: &["~/.asdfrc carries no credentials (plugin versions only)"],
        doc: "asdf-vm.com/manage/configuration: $ASDF_DATA_DIR (default ~/.asdf); installs in installs/, shims in shims/",
    },
    ToolRow {
        id: "mise",
        folders: &[".local/share/mise", ".cache/mise"],
        caches: &[".cache/mise"],
        markers: &[".mise.toml", "mise.toml", ".tool-versions"],
        commands: &["mise"],
        never: &["~/.config/mise/config.toml with [env] tokens (not put back)"],
        doc: "mise.jdx.dev/configuration and directories: data in $XDG_DATA_HOME/mise (default ~/.local/share/mise)",
    },
    ToolRow {
        id: "sdkman",
        folders: &[".sdkman"],
        caches: &[],
        markers: &[".sdkmanrc", "pom.xml", "build.gradle", "build.gradle.kts"],
        commands: &["sdk", "java", "javac", "mvn", "gradle"],
        never: &["~/.sdkman/etc/config carries no credentials"],
        doc: "sdkman.io/usage: installation in ~/.sdkman, SDKs in candidates/<name>/<version>/bin",
    },
    ToolRow {
        id: "jenv",
        folders: &[".jenv"],
        caches: &[],
        markers: &[".java-version", "pom.xml"],
        commands: &["jenv", "java"],
        never: &["no credentials live in ~/.jenv (versions and shims only)"],
        doc: "jenv.be (github.com/jenv/jenv): installation in ~/.jenv, versions in versions/, shims in shims/",
    },
    ToolRow {
        id: "rbenv",
        folders: &[".rbenv"],
        caches: &[],
        markers: &[".ruby-version", "Gemfile", "Gemfile.lock", "*.gemspec"],
        commands: &["rbenv", "ruby", "gem", "bundle", "bundler"],
        never: &[
            "~/.gem/credentials (F)",
            "~/.bundle/config with mirrors carrying auth (F **/.bundle/config)",
        ],
        doc: "rbenv README (github.com/rbenv/rbenv): installation in ~/.rbenv, versions in versions/X.Y.Z/bin",
    },
    ToolRow {
        id: "rvm",
        folders: &[".rvm"],
        caches: &[],
        markers: &[".ruby-version", ".ruby-gemset", "Gemfile", "Gemfile.lock"],
        commands: &["rvm", "ruby", "gem"],
        never: &["~/.gem/credentials (F)"],
        doc: "rvm.io/rvm/install and rubies: installation in ~/.rvm, rubies in rubies/, wrappers in wrappers/",
    },
    ToolRow {
        id: "dotnet",
        folders: &[".dotnet", ".nuget/packages"],
        caches: &[".nuget/packages"],
        markers: &["global.json", "*.csproj", "*.fsproj", "*.sln"],
        commands: &["dotnet", "nuget"],
        never: &[
            "nuget.config with packageSourceCredentials (F **/nuget.config)",
            "~/.config/NuGet/NuGet.Config (F)",
        ],
        doc: "learn.microsoft.com/dotnet (script install in ~/.dotnet) and nuget package folders (~/.nuget/packages)",
    },
    ToolRow {
        id: "java",
        folders: &[".m2/repository", ".gradle/caches"],
        caches: &[".m2/repository", ".gradle/caches"],
        markers: &[
            "pom.xml",
            "build.gradle",
            "build.gradle.kts",
            ".sdkmanrc",
            ".java-version",
        ],
        commands: &["mvn", "gradle", "java", "javac", "kotlinc"],
        never: &[
            "~/.m2/settings.xml with servers carrying passwords (F)",
            "~/.gradle/gradle.properties (F)",
            "~/.gradle/init.d (D)",
        ],
        doc: "maven.apache.org/settings (local repository, default ~/.m2/repository) and gradle.org (dependency cache in ~/.gradle/caches)",
    },
    ToolRow {
        id: "localbin",
        folders: &[".local/bin", "bin"],
        caches: &[],
        markers: &[],
        commands: &[],
        never: &[
            "links are followed only to a program inside a table row's own folder or to one admitted regular file, never to a folder; anything else (a project, a private dir, a refused target) brings nothing in",
        ],
        doc: "XDG Base Directory (~/.local/bin on PATH) and FHS (~/bin on PATH)",
    },
];

/// The one guest place of wefton where home tools stand, read-only: a row
/// folder mounts at [`GUEST_TOOLS`]`/<row>/<home-relative folder>`, the same
/// for a worker, a reviewer and a check.
pub const GUEST_TOOLS: &str = "/opt/wefton/tools";
/// The private bin folder of a launch: one entry per program, each pointing
/// at its guest place. It stands on `PATH` after wefton's own commands, the
/// vendor's and the projected toolchain, so a tool of the home never hides
/// one of wefton.
pub const GUEST_BIN: &str = "/opt/wefton/tools/bin";
/// Where a check mounts folders the leader opened (turns see them under
/// `/host`, where they are already mounted; checks have no host view).
/// Openings stay mounts; only table rows are copied.
pub const GUEST_OPENED: &str = "/opt/wefton/tools/opened";

/// Where in the data folder the judged copies of the rows stand:
/// `<data>/home-tools/<row>/<fingerprint>/`, 0700, read-only afterwards.
/// Only copies are ever mounted; no home path reaches a sandbox for tools.
pub const STORE_DIR: &str = "home-tools";
/// The copy's record: its fingerprint, size, what it left out and named, and
/// the caches it skipped. It stands beside the copy —
/// `<row>/<fingerprint>.copy.json` — never at the copy's root, which the
/// sandbox mounts and the agent reads.
#[cfg(target_os = "linux")]
const COPY_SUFFIX: &str = ".copy.json";
/// The lock of one copy: `<row>/<fingerprint>.lock`, beside the copy, never
/// inside what the sandbox mounts. A launch holds it shared from the plan
/// until its sandbox ends; pruning takes it exclusively without waiting, so
/// a copy a sandbox still uses is never pruned, at any limit.
#[cfg(target_os = "linux")]
const LOCK_SUFFIX: &str = ".lock";
/// At most this many bytes in one row's copy: several node, Python or Java
/// versions fit; a multi-GB prefix (a CUDA conda env, a full TeX tree) does
/// not and is left out and named instead of doubled on disk.
pub const MAX_ROW_COPY_BYTES: u64 = 512 * 1024 * 1024;
/// At most this many bytes in all rows' copies together: about a full
/// toolchain set for two or three rows; the data folder is not a second home.
pub const MAX_STORE_BYTES: u64 = 1024 * 1024 * 1024;
/// At most this many bytes of package caches in one row's copy: caches have
/// a purse of their own, apart from the tools, so they never push a tool
/// out. A cache that fits is copied fresh; one that does not is left out,
/// named once, and looked at again at every start.
pub const MAX_CACHE_COPY_BYTES: u64 = 512 * 1024 * 1024;
/// The environment that raises the row limit, in MiB: setting it to 2048
/// doubles the default twice. Unset or unparsable means the default.
pub const ROW_LIMIT_MB_ENV: &str = "WEFTON_HOME_TOOLS_MAX_ROW_MB";
/// The environment that raises the store-wide limit, in MiB.
pub const STORE_LIMIT_MB_ENV: &str = "WEFTON_HOME_TOOLS_MAX_STORE_MB";
/// The environment that raises one row's cache purse, in MiB.
pub const CACHE_LIMIT_MB_ENV: &str = "WEFTON_HOME_TOOLS_MAX_CACHE_MB";

/// A limit in MiB from its text: a positive number, else the default. At
/// least 1 MiB, so a zero never refuses every row.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn limit_mb_from_text(text: Option<&str>, default_mb: u64) -> u64 {
    text.and_then(|text| text.trim().parse::<u64>().ok())
        .filter(|mb| *mb > 0)
        .unwrap_or(default_mb)
}

/// A limit in MiB from the environment: a positive number, else the default.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn limit_mb_from_env(name: &str, default_mb: u64) -> u64 {
    limit_mb_from_text(std::env::var(name).ok().as_deref(), default_mb)
}

/// The row limit in bytes: the default, or the environment when it raises it.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn max_row_copy_bytes() -> u64 {
    limit_mb_from_env(ROW_LIMIT_MB_ENV, 512).saturating_mul(1024 * 1024)
}

/// The store-wide limit in bytes: the default, or the environment.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn max_store_bytes() -> u64 {
    limit_mb_from_env(STORE_LIMIT_MB_ENV, 1024).saturating_mul(1024 * 1024)
}

/// One row's cache purse in bytes: the default, or the environment.
#[cfg(target_os = "linux")]
fn max_cache_copy_bytes() -> u64 {
    limit_mb_from_env(CACHE_LIMIT_MB_ENV, 512).saturating_mul(1024 * 1024)
}
/// At most this many entries in one row's copy; beyond it the row is too
/// large. Bounds copy time to seconds.
#[cfg(target_os = "linux")]
const MAX_COPY_ENTRIES: usize = 100_000;
/// The fingerprint walks the row's own top levels this deep: installs and
/// removals change names there (a new nvm version lands at depth 3), while
/// an in-place change deep in the tree does not rebuild the copy — judged
/// once, a snapshot. Bounded below.
#[cfg(target_os = "linux")]
const FINGERPRINT_DEPTH: u32 = 4;
/// At most this many entries in the fingerprint walk: metadata only, cheap.
#[cfg(target_os = "linux")]
const MAX_FINGERPRINT_ENTRIES: usize = 8192;
/// At most this many entries in the fingerprint's walk of one row's caches,
/// shared across its cache roots: number of files, sum of sizes and newest
/// change time. Past it the summary saturates.
#[cfg(target_os = "linux")]
const MAX_CACHE_FINGERPRINT_ENTRIES: usize = 100_000;

/// Why a row folder does not come in: refused by the red list, not checked
/// (too large to check, or the check itself failed), or too large to copy.
pub const ROW_RED_LISTED: &str = "red_listed";
pub const ROW_NOT_CHECKED: &str = "not_checked";
pub const ROW_TOO_LARGE: &str = "too_large";
/// An installed row no marker, check or script asks for.
pub const ROW_NOT_USED: &str = "not_used_by_project";
/// A row whose tools a launch carries: its folders mount at [`GUEST_TOOLS`].
pub const ROW_BROUGHT_IN: &str = "brought_in";
/// Rust tools come from the projected toolchain, not from a home folder.
pub const ROW_PROJECTED: &str = "projected_separately";

/// Why a bin entry is left out: its target is refused by the red list, its
/// target sits in a table folder whose row the project does not use, its
/// target does not come in at all, or there are more programs than fit.
pub const LEFT_RED_LIST: &str = "red_list";
pub const LEFT_ROW_NOT_USED: &str = "row_not_used";
pub const LEFT_NOT_ADMITTED: &str = "not_admitted";
pub const LEFT_TOO_MANY: &str = "too_many";

/// Why an opening stays closed: a socket, a pipe or a protected file in it has
/// a name that no launch argument can spell.
pub const OPENING_UNCOVERABLE: &str = "uncoverable_path";

/// At most this many programs in the private bin folder of a launch.
const MAX_ENTRIES: usize = 1024;
/// At most this many left-out entries named per launch.
const MAX_LEFT_OUT: usize = 128;

/// Which sandbox a [`ToolPlan`] is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PlanMode {
    /// A turn (worker, engineer, reviewer): leader-opened folders are already
    /// mounted under `/host`, so entries point there and no mounts are added.
    Turn,
    /// A check: no host view, so opened folders mount at [`GUEST_OPENED`].
    Check,
}

/// One mount of a [`ToolPlan`]: a row's judged copy, or (for checks)
/// a leader-opened folder. `host` is a copy under wefton's data folder or an
/// opened path — never a home tool path. `guest` is an absolute guest path.
pub struct ToolMount {
    pub host: PathBuf,
    pub guest: String,
}

/// One cover inside a mount of the plan: a red-list cover or a bound socket,
/// by its host path and its guest path. Row copies need none: they are judged
/// while copied; `/host` is covered by the launch that mounts it.
pub struct ToolMask {
    pub host: PathBuf,
    pub guest: String,
    pub directory: bool,
}

/// One entry of the private bin folder: `name` runnable by name, pointing at
/// its guest place `target`.
pub struct ToolEntry {
    pub name: String,
    pub target: String,
}

/// One bin entry left out, and named: `name` is the program name (empty for
/// the overflow marker), `path` the home path it was found at, if any, and
/// `reason` one of [`LEFT_RED_LIST`], [`LEFT_ROW_NOT_USED`],
/// [`LEFT_NOT_ADMITTED`] or [`LEFT_TOO_MANY`].
pub struct LeftOut {
    pub name: String,
    pub path: Option<PathBuf>,
    pub reason: &'static str,
}

/// One row of the table that is installed on this host: brought in, or why
/// not. `reason` is one of [`ROW_BROUGHT_IN`], [`ROW_NOT_USED`],
/// [`ROW_PROJECTED`], [`ROW_RED_LISTED`] or [`ROW_NOT_CHECKED`].
pub struct RowStatus {
    pub id: &'static str,
    pub used_by_project: bool,
    pub reason: &'static str,
    /// When the reason is [`ROW_TOO_LARGE`]: which folder is too large, how
    /// large, and which limit it passes.
    pub too_large: Option<TooLarge>,
    /// Home-relative caches of the row left out of the copy, told once so
    /// `doctor` can name them.
    pub skipped_caches: Vec<String>,
}

/// A row above a size limit: the folder measured when the limit passed,
/// how large (the row's sum of sizes, or the store's total with the row for
/// a store-wide refusal), the limit in bytes, and whether it is the
/// store-wide limit (`false` means the row's own). The notice names all
/// four, with the command that raises the limit.
#[derive(Clone, Debug)]
pub struct TooLarge {
    pub folder: PathBuf,
    pub bytes: u64,
    pub limit: u64,
    pub store: bool,
}

/// One opened path that is not in this launch: its host path and why, a reason
/// of [`judge_opening`]. The path is also in
/// [`ToolPlan::skipped`], so the launch record names it.
pub struct OpeningRefusal {
    pub path: PathBuf,
    pub closed: Closed,
}

/// What of the home tools a launch gets: the mounts, the covers inside a
/// check's opened mounts, the private bin entries, what is left out and
/// named, and every installed row, brought in or why not.
pub struct ToolPlan {
    pub mounts: Vec<ToolMount>,
    pub masks: Vec<ToolMask>,
    pub entries: Vec<ToolEntry>,
    pub left_out: Vec<LeftOut>,
    pub rows: Vec<RowStatus>,
    /// Installed row folders refused or unchecked: the launch record names
    /// them to the leader.
    pub skipped: Vec<PathBuf>,
    /// Opened folders not opened for this launch, with why.
    pub opening_refusals: Vec<OpeningRefusal>,
}

/// A marker in the project folder or in one of its direct sub-folders. A
/// `*.ext` marker matches any file with that extension.
fn project_has(project: &Path, marker: &str) -> bool {
    if let Some(ext) = marker.strip_prefix("*.") {
        let naive = |dir: &Path| {
            std::fs::read_dir(dir).is_ok_and(|entries| {
                entries.flatten().take(200).any(|entry| {
                    entry.path().extension().is_some_and(|got| got == ext)
                        && entry.file_type().is_ok_and(|kind| kind.is_file())
                })
            })
        };
        naive(project)
            || std::fs::read_dir(project).is_ok_and(|entries| {
                entries
                    .flatten()
                    .take(200)
                    .any(|entry| entry.path().is_dir() && naive(&entry.path()))
            })
    } else {
        project.join(marker).is_file()
            || std::fs::read_dir(project).is_ok_and(|entries| {
                entries
                    .flatten()
                    .take(200)
                    .any(|entry| entry.path().join(marker).is_file())
            })
    }
}

/// The first words of the commands a project runs: its `package.json` scripts
/// and the command lines of the shell scripts at its root. Each value is split
/// on shell separators so `jest --x && eslint .` yields `jest` and `eslint`.
pub fn script_first_words(project: &Path) -> Vec<String> {
    let mut words = Vec::new();
    if let Ok(text) = std::fs::read_to_string(project.join("package.json"))
        && text.len() <= 1024 * 1024
        && let Ok(json) = serde_json::from_str::<serde_json::Value>(&text)
        && let Some(scripts) = json.get("scripts").and_then(serde_json::Value::as_object)
    {
        for script in scripts.values().filter_map(serde_json::Value::as_str) {
            words.extend(first_words(script));
        }
    }
    if let Ok(entries) = std::fs::read_dir(project) {
        for entry in entries.flatten().take(200) {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "sh")
                && entry.file_type().is_ok_and(|kind| kind.is_file())
                && let Ok(text) = std::fs::read_to_string(&path)
                && text.len() <= 256 * 1024
            {
                for line in text.lines().take(200) {
                    let line = line.trim();
                    if line.is_empty() || line.starts_with('#') {
                        continue;
                    }
                    words.extend(first_words(line));
                }
            }
        }
    }
    words.sort();
    words.dedup();
    words.truncate(64);
    words
}

/// The command words of a check's argv: the program itself, plus the script's
/// first words for `sh -c` in every shell form (`sh -ec`, `bash -c`,
/// `bash -lc`, flags split over arguments). An `env` prefix (`env A=b prog`)
/// names the program behind it, and a shell behind that is read the same way.
pub fn argv_first_words(argv: &[String]) -> Vec<String> {
    let mut words = Vec::new();
    // At most a few `env` prefixes: `env A=b env C=d prog`.
    let mut current: Vec<String> = argv.to_vec();
    for _ in 0..8 {
        let Some(first) = current.first() else {
            break;
        };
        if basename(first) != "env" {
            break;
        }
        // `env -S "..."` (and `--split-string`) splits its value on spaces
        // into words the program sees; expand those words once, before the
        // program is sought, so `env -S "python -u x"` names python. Past
        // the program the expansion is harmless: arguments are not read.
        let mut expanded: Vec<String> = Vec::with_capacity(current.len());
        let mut args = current[1..].iter();
        while let Some(arg) = args.next() {
            if arg == "-S" || arg == "--split-string" {
                if let Some(value) = args.next() {
                    // coreutils also unquotes; first words need the split.
                    expanded.extend(value.split_whitespace().map(str::to_owned));
                }
            } else if let Some(value) = arg.strip_prefix("--split-string=") {
                expanded.extend(value.split_whitespace().map(str::to_owned));
            } else {
                expanded.push(arg.clone());
            }
        }
        // Past the assignments and the bare flags; the flags with a value
        // (`-u`/`--unset`, `-C`/`--chdir`, the `--*-signal` trio) eat the
        // next argument, like the program's own.
        let mut skip = 0;
        while let Some(next) = expanded.get(skip) {
            if next.contains('=') && !next.starts_with('-') {
                skip += 1;
            } else if *next == "-u"
                || *next == "--unset"
                || *next == "-C"
                || *next == "--chdir"
                || *next == "--block-signal"
                || *next == "--default-signal"
                || *next == "--ignore-signal"
            {
                skip += 2;
            } else if next.starts_with('-') && *next != "-" {
                skip += 1;
            } else {
                break;
            }
        }
        current = expanded
            .get(skip.min(expanded.len())..)
            .unwrap_or(&[])
            .to_vec();
    }
    if let Some(first) = current.first() {
        words.push(basename(first));
        if matches!(basename(first).as_str(), "sh" | "bash")
            && let Some(script) = shell_script(&current[1..])
        {
            words.extend(first_words(script));
        }
    }
    words.sort();
    words.dedup();
    words
}

/// The last path segment of a program word.
fn basename(word: &str) -> String {
    word.rsplit('/').next().unwrap_or(word).to_owned()
}

/// The script of `sh`/`bash` arguments: the argument after the flags when one
/// of them carries `c` (`-c`, `-ec`, `-lc`, or split as `-e -c`). Short flags
/// may combine (`-eo pipefail -c` is `-e`, `-o pipefail`, `-c`); `-o` eats
/// its value, attached or next. Long flags are skipped but never match, so
/// `--rcfile x` does not read `x` as a script. A file argument
/// (`sh script.sh`) is not read.
fn shell_script(args: &[String]) -> Option<&str> {
    let mut args = args.iter();
    loop {
        let flag = args.next()?;
        if flag == "--" {
            return None;
        }
        if flag.starts_with("--") {
            continue;
        }
        if !flag.starts_with('-') || flag == "-" {
            return None;
        }
        let mut letters = flag[1..].chars();
        for letter in letters.by_ref() {
            if letter == 'c' {
                // An attached rest is the script (`-cecho hi`); else the
                // next argument.
                let rest = letters.as_str();
                if !rest.is_empty() {
                    return Some(rest);
                }
                return args.next().map(String::as_str);
            }
            if letter == 'o' {
                // `-o` eats its value: the attached rest, or the next
                // argument (`-eo pipefail`, `-o errexit`).
                if letters.as_str().is_empty() {
                    args.next()?;
                }
                break;
            }
        }
    }
}

/// The first word of each `&&`/`||`/`;`/`|` segment of each line: the program
/// that segment runs.
fn first_words(script: &str) -> Vec<String> {
    script
        .split('\n')
        .flat_map(|line| {
            line.replace("&&", ";")
                .replace("||", ";")
                .split([';', '|'])
                .filter_map(|segment| {
                    segment
                        .split_whitespace()
                        .find(|word| !word.contains('=') && !word.starts_with('-'))
                        .map(|word| word.trim_matches(|c| c == '"' || c == '\'').to_owned())
                        .filter(|word| {
                            !word.is_empty()
                                && word.bytes().all(|c| {
                                    c.is_ascii_alphanumeric()
                                        || matches!(c, b'-' | b'_' | b'+' | b'.' | b'/')
                                })
                        })
                        .map(|word| word.rsplit('/').next().unwrap_or(&word).to_owned())
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The rows the projects use: a marker in the project, a first word of its
/// scripts that names one of the row's commands, or a first word of its
/// checks (`check_words`) that does. The `localbin` row applies when any
/// other row does (its shims point at those tools) or when a script or check
/// names a command found in one of its folders on this host. Rust is not a
/// row here: its toolchain is projected, never mounted.
pub fn rows_for_projects(
    projects: &[PathBuf],
    home: &Path,
    check_words: &[&str],
) -> Vec<&'static ToolRow> {
    let mut rows: Vec<&'static ToolRow> = TOOL_ROWS
        .iter()
        .filter(|row| row.id != "localbin" && row.id != "rust")
        .filter(|row| {
            projects.iter().any(|project| {
                row.markers
                    .iter()
                    .any(|marker| project_has(project, marker))
                    || (!row.commands.is_empty()
                        && (script_first_words(project)
                            .iter()
                            .any(|word| row.commands.contains(&word.as_str()))
                            || check_words.iter().any(|word| row.commands.contains(word))))
            })
        })
        .collect();
    if (!rows.is_empty()
        || projects
            .iter()
            .any(|project| bin_command_used(project, home))
        || check_words.iter().any(|word| bin_has(home, word)))
        && let Some(localbin) = TOOL_ROWS.iter().find(|row| row.id == "localbin")
    {
        rows.push(localbin);
    }
    rows
}

/// Whether the project uses Rust: a marker, a script word or a check word
/// naming it. Apart from the mount table, for `doctor` and the notice.
pub fn rust_used(projects: &[PathBuf], check_words: &[&str]) -> bool {
    let Some(rust) = TOOL_ROWS.iter().find(|row| row.id == "rust") else {
        return false;
    };
    projects.iter().any(|project| {
        rust.markers
            .iter()
            .any(|marker| project_has(project, marker))
            || script_first_words(project)
                .iter()
                .any(|word| rust.commands.contains(&word.as_str()))
            || check_words.iter().any(|word| rust.commands.contains(word))
    })
}

/// Whether a script of the project names a command that exists in the home's
/// `.local/bin` or `bin` on this host.
fn bin_command_used(project: &Path, home: &Path) -> bool {
    let words = script_first_words(project);
    !words.is_empty() && words.iter().any(|word| bin_has(home, word))
}

/// Whether `word` names an entry of the home's `bin` or `.local/bin`.
fn bin_has(home: &Path, word: &str) -> bool {
    ["bin", ".local/bin"].iter().any(|dir| {
        home.join(dir)
            .join(word)
            .symlink_metadata()
            .is_ok_and(|info| info.is_file() || info.is_symlink())
    })
}

/// The red-list covers at and below `source`, host paths with their kind, or
/// the reason the source does not come in. The data folder is required: the
/// user's red list and the `@data` rules live there, and without it they
/// would be silently skipped. Off Linux there is no red list on this path:
/// every existing source is admitted uncovered.
#[cfg(target_os = "linux")]
fn projection_scan(
    home: &str,
    data_dir: &Path,
    source: &Path,
) -> Result<Vec<(PathBuf, bool)>, &'static str> {
    scan_with_homes(&[home.to_owned()], data_dir, source, &[])
        .map(|found| found.covers)
        .map_err(|closed| closed.reason)
}

/// What one judge found: the covers inside the opening, and the folders
/// that could not be listed (each covered whole, each told).
struct Judged {
    covers: Vec<(PathBuf, bool)>,
    unsearched: Vec<PathBuf>,
}

#[cfg(target_os = "linux")]
fn scan_with_homes(
    homes: &[String],
    data_dir: &Path,
    source: &Path,
    scope: &[PathBuf],
) -> Result<Judged, Closed> {
    match super::host_red_list::projection_masks_scoped(homes, Some(data_dir), source, scope) {
        Ok(found) => Ok(Judged {
            covers: found
                .masks
                .into_iter()
                .map(|mask| (mask.path, mask.directory))
                .collect(),
            unsearched: found.unsearched,
        }),
        Err(error) => {
            let count = |name: &str| match error.details.get(name) {
                Some(JsonValue::Number(JsonNumber::Unsigned(count))) => *count as usize,
                _ => 0,
            };
            let (reason, count) = match error.details.get("reason") {
                Some(JsonValue::String(reason)) => match reason.as_str() {
                    "red_list_uncoverable" => (OPENING_UNCOVERABLE, 0),
                    "red_list_projection_denied" | "red_list_core_exception" => (ROW_RED_LISTED, 0),
                    "red_list_scan_limit" => (OPEN_UNFINISHED, count("searched")),
                    "red_list_mask_limit" => (OPEN_TOO_MANY, count("hidden")),
                    _ => (ROW_NOT_CHECKED, 0),
                },
                _ => (ROW_NOT_CHECKED, 0),
            };
            Err(Closed { reason, count })
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn projection_scan(
    _home: &str,
    _data_dir: &Path,
    _source: &Path,
) -> Result<Vec<(PathBuf, bool)>, &'static str> {
    Ok(Vec::new())
}

#[cfg(not(target_os = "linux"))]
fn scan_with_homes(
    _homes: &[String],
    _data_dir: &Path,
    _source: &Path,
    _scope: &[PathBuf],
) -> Result<Judged, Closed> {
    Ok(Judged {
        covers: Vec::new(),
        unsearched: Vec::new(),
    })
}

/// Why a path is not opened, besides [`ROW_RED_LISTED`] and [`ROW_NOT_CHECKED`].
pub const OPEN_WHOLE_HOME: &str = "whole_home";
pub const OPEN_RUNTIME_FOLDER: &str = "runtime_folder";
pub const OPEN_DATA_FOLDER: &str = "data_folder";
pub const OPEN_DRIVE_COVERS: &str = "drive_covers";
pub const OPEN_MOVED: &str = "moved";
pub const OPEN_PIPE: &str = "pipe";
pub const OPEN_SOCKET: &str = "socket";
pub const OPEN_DEVICE: &str = "device";
pub const OPEN_NO_ANSWER: &str = "no_answer";
pub const OPEN_UNFINISHED: &str = "search_unfinished";
pub const OPEN_TOO_MANY: &str = "too_much_to_hide";
/// A folder inside an opening that could not be listed: covered whole, and
/// told. The opening itself still stands.
pub const OPEN_UNSEARCHED: &str = "search_unfinished_part";
/// A sign-in folder: every sandbox keeps it covered, opened or not.
pub const OPEN_SIGN_IN: &str = "sign_in";

/// The most time a look at one path may take, and the search in it: a network
/// disk that is gone answers nothing for ever.
const LOOK_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);
/// The search ends by itself; this is for a disk that stops to answer in it.
#[cfg(target_os = "linux")]
const SEARCH_LIMIT: std::time::Duration =
    super::host_red_list::SEARCH_LIMIT.saturating_add(LOOK_LIMIT);
#[cfg(not(target_os = "linux"))]
const SEARCH_LIMIT: std::time::Duration = LOOK_LIMIT;
/// The most covers in all openings of a launch: bubblewrap takes 9,000 words in
/// all, a cover takes up to four, and the tools and the project need theirs.
const MAX_HIDDEN: usize = 600;

/// Why a path stays closed, with how much was found where that is the reason:
/// things to hide, or files searched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Closed {
    pub reason: &'static str,
    pub count: usize,
}

impl From<&'static str> for Closed {
    fn from(reason: &'static str) -> Self {
        Self { reason, count: 0 }
    }
}

/// `work`, unless it takes longer than `limit`. What does not come back keeps
/// its thread until the kernel answers.
pub fn within<T: Send + 'static>(
    limit: std::time::Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (send, answer) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .spawn(move || {
            let _ = send.send(work());
        })
        .ok()?;
    answer.recv_timeout(limit).ok()
}

/// The real path of `path`, when the disk answers in time.
pub fn real_path(path: &Path) -> Option<PathBuf> {
    let path = path.to_owned();
    within(LOOK_LIMIT, move || path.canonicalize().ok())?
}

/// The kind of a path that is neither a folder nor a plain file: a sandbox
/// could write through it to a program outside, read-only mount or not.
fn special_kind(kind: std::fs::FileType) -> Option<&'static str> {
    if kind.is_dir() || kind.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        if kind.is_fifo() {
            return Some(OPEN_PIPE);
        }
        if kind.is_socket() {
            return Some(OPEN_SOCKET);
        }
    }
    Some(OPEN_DEVICE)
}

/// Live runtime folders of the host (sockets of the session, devices), and the
/// places where WSL shows them a second time.
const RUNTIME_FOLDERS: [&str; 7] = [
    "/dev",
    "/proc",
    "/run",
    "/sys",
    "/init",
    "/mnt/wsl",
    "/mnt/wslg",
];

/// May the leader open `path`, a real path anywhere on this computer? The one
/// judge of `home open`, of every launch and of every check. The answer is the
/// red-list covers inside it. `homes` are the home folders of this computer.
/// Nothing is remembered between two starts: every start looks again.
pub fn judge_opening(
    path: &Path,
    homes: &[PathBuf],
    data_dir: &Path,
) -> Result<Vec<(PathBuf, bool)>, Closed> {
    judge_full(path, homes, data_dir, &[]).map(|found| found.covers)
}

/// [`judge_opening`], with the folders that could not be listed: each is
/// covered whole, and each is told. `scope` names the launch project roots
/// whose history is not judged by its content; openings pass none.
fn judge_full(
    path: &Path,
    homes: &[PathBuf],
    data_dir: &Path,
    scope: &[PathBuf],
) -> Result<Judged, Closed> {
    let look = path.to_owned();
    let search = (
        path.to_owned(),
        homes.to_vec(),
        data_dir.to_owned(),
        scope.to_vec(),
    );
    let answer = within(LOOK_LIMIT, move || look_at(&look)).and_then(|looked| match looked {
        Ok(()) => within(SEARCH_LIMIT, move || {
            judge_seen(&search.0, &search.1, &search.2, &search.3)
        }),
        Err(reason) => Some(Err(reason.into())),
    });
    answer.unwrap_or(Err(OPEN_NO_ANSWER.into()))
}

/// One entry of what a launch shows: a judged path with the covers inside
/// it. The only way to make one is the judge: openings, the project's
/// repository, reference roots, data mounts and git folders all pass here,
/// and each gets its covers (and, at the mount, its sockets masked). There
/// is no way around the judge into the view.
pub struct ShownEntry {
    path: PathBuf,
    covers: Vec<(PathBuf, bool)>,
    unsearched: Vec<PathBuf>,
}

impl ShownEntry {
    /// The one door to the view: judge `path` now. `Err` means not shown.
    pub fn judge(path: PathBuf, homes: &[PathBuf], data_dir: &Path) -> Result<Self, Closed> {
        Self::judge_scoped(path, homes, data_dir, &[])
    }

    /// [`judge`] for a launch project root: `scope` carries the root, whose
    /// history the red list does not judge by its content. Openings never
    /// take this path.
    pub fn judge_scoped(
        path: PathBuf,
        homes: &[PathBuf],
        data_dir: &Path,
        scope: &[PathBuf],
    ) -> Result<Self, Closed> {
        judge_full(&path, homes, data_dir, scope).map(|found| Self {
            path,
            covers: found.covers,
            unsearched: found.unsearched,
        })
    }

    /// The judged path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The covers inside it, from the one search that let it in.
    pub fn covers(&self) -> &[(PathBuf, bool)] {
        &self.covers
    }

    /// Folders inside it that could not be listed: covered whole, told apart.
    pub fn unsearched(&self) -> &[PathBuf] {
        &self.unsearched
    }

    /// Take in the covers of a judged entry below this one: a folder that is
    /// already put back brings its contents along, covers included.
    fn absorb(&mut self, nested: &ShownEntry) {
        self.covers.extend(nested.covers.iter().cloned());
        for sub in nested.unsearched.iter() {
            if !self.unsearched.contains(sub) {
                self.unsearched.push(sub.clone());
            }
        }
    }
}

/// What stands at `path` now, without opening it: a link put in its place
/// later leads elsewhere, and only a folder or a plain file may be opened.
fn look_at(path: &Path) -> Result<(), &'static str> {
    // Keep the original inode alive so a replacement folder is still moved.
    #[cfg(target_os = "linux")]
    let original = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
            .open(path)
            .map_err(|_| OPEN_MOVED)?
    };
    let (real, kind) = pinned(path).ok_or(OPEN_MOVED)?;
    if real != path {
        return Err(OPEN_MOVED);
    }
    let is_dir = kind.is_dir();
    if let Some(reason) = special_kind(kind) {
        return Err(reason);
    }
    // May this user read it? Never waits, whatever stands there by now.
    let mut open = std::fs::OpenOptions::new();
    open.read(true);
    #[cfg(target_os = "linux")]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut open, libc::O_NONBLOCK | libc::O_NOFOLLOW);
    open.open(path).map(|_| ()).map_err(|error| {
        // A folder that stands but cannot be listed is unsearchable, not
        // moved; what is gone or was replaced on the way is still moved.
        if is_dir
            && error.kind() == std::io::ErrorKind::PermissionDenied
            && path.symlink_metadata().is_ok_and(|info| {
                if !info.file_type().is_dir() {
                    return false;
                }
                #[cfg(target_os = "linux")]
                {
                    use std::os::unix::fs::MetadataExt;
                    original.metadata().is_ok_and(|before| {
                        before.dev() == info.dev() && before.ino() == info.ino()
                    })
                }
                #[cfg(not(target_os = "linux"))]
                {
                    true
                }
            })
        {
            OPEN_UNSEARCHED
        } else {
            OPEN_MOVED
        }
    })
}

fn judge_seen(
    path: &Path,
    homes: &[PathBuf],
    data_dir: &Path,
    scope: &[PathBuf],
) -> Result<Judged, Closed> {
    if path.parent().is_none() || homes.iter().any(|home| home.starts_with(path)) {
        return Err(OPEN_WHOLE_HOME.into());
    }
    // The session's socket folder itself is never opened; what is below it
    // is judged folder by folder, like everywhere else.
    if path == Path::new("/tmp") {
        return Err(OPEN_RUNTIME_FOLDER.into());
    }
    if let Some(reason) = never_opened_reason(path, &never_opened(homes, data_dir)) {
        return Err(reason.into());
    }
    let text = |path: &Path| path.to_str().map(str::to_owned).ok_or(ROW_NOT_CHECKED);
    let mut rules_for = homes
        .iter()
        .map(|home| text(home))
        .collect::<Result<Vec<_>, _>>()?;
    for copy in home_copies(path) {
        rules_for.push(text(&copy)?);
    }
    let found = scan_with_homes(&rules_for, data_dir, path, scope)?;
    if found.covers.iter().any(|(cover, _)| cover == path) {
        return Err(OPEN_TOO_MANY.into());
    }
    #[cfg(target_os = "linux")]
    if !found.covers.is_empty()
        && super::wsl::resolved_drive_path(path, &super::wsl::host_windows_drives()).is_some()
    {
        return Err(OPEN_DRIVE_COVERS.into());
    }
    Ok(found)
}

/// The one table of places that are never opened, each with why: wefton's
/// data, the live runtime folders, the session runtime folder, and the
/// sign-in folders. Each as written and as resolved, so neither a spelling
/// nor a link gets around the table.
fn never_opened(_homes: &[PathBuf], data_dir: &Path) -> Vec<(PathBuf, &'static str)> {
    let mut places: Vec<(PathBuf, &'static str)> = Vec::new();
    let mut push = |path: PathBuf, reason: &'static str| {
        let resolved = path.canonicalize().unwrap_or_else(|_| path.clone());
        if resolved != path {
            places.push((resolved, reason));
        }
        places.push((path, reason));
    };
    push(data_dir.to_owned(), OPEN_DATA_FOLDER);
    for root in RUNTIME_FOLDERS {
        push(PathBuf::from(root), OPEN_RUNTIME_FOLDER);
    }
    if let Some(session) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
        && session.is_absolute()
    {
        push(session, OPEN_RUNTIME_FOLDER);
    }
    // Sign-in folders are login masks, a Linux bubblewrap table.
    #[cfg(target_os = "linux")]
    for home in _homes {
        for runtime in super::bwrap_launch::login::RUNTIMES {
            for (relative, _) in super::bwrap_launch::login::mask_paths(runtime) {
                push(home.join(relative), OPEN_SIGN_IN);
            }
        }
    }
    places.sort();
    places.dedup();
    places
}

/// Why `path` is never opened: it is a never-opened place, it lies below
/// one, or it holds one. A runtime place that is not there holds nothing
/// back: a missing runtime folder refuses no parent. The data folder holds
/// its parents back even before it is made.
fn never_opened_reason(path: &Path, places: &[(PathBuf, &'static str)]) -> Option<&'static str> {
    places.iter().find_map(|(place, reason)| {
        let holds_place = place.starts_with(path)
            && (*reason == OPEN_DATA_FOLDER || place.symlink_metadata().is_ok());
        (path.starts_with(place) || holds_place).then_some(*reason)
    })
}

/// Folders at or below `path` that look like a copy of a home folder (a backup
/// disk): the home rules of the red list hold in them too.
pub(crate) fn home_copies(path: &Path) -> Vec<PathBuf> {
    const SIGNS: [&str; 3] = [".ssh", ".aws", ".gnupg"];
    let mut copies = Vec::new();
    let mut level = vec![path.to_owned()];
    let mut left = 4096usize;
    for _ in 0..4 {
        let mut next = Vec::new();
        for folder in level {
            if SIGNS.iter().any(|sign| folder.join(sign).is_dir()) {
                copies.push(folder.clone());
            }
            for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
                left = left.saturating_sub(1);
                if left == 0 {
                    return copies;
                }
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    next.push(entry.path());
                }
            }
        }
        level = next;
    }
    copies
}

/// The home folders of this computer, with `home`.
fn known_homes(home: &Path) -> Vec<PathBuf> {
    #[cfg(target_os = "linux")]
    let mut homes = super::host_inventory::HostInventoryOwner::system()
        .snapshot()
        .map(|inventory| hidden_homes(&inventory.user_homes))
        .unwrap_or_default();
    #[cfg(not(target_os = "linux"))]
    let mut homes = Vec::new();
    if !homes.iter().any(|known| known == home) {
        homes.push(home.to_owned());
    }
    homes
}

/// May this path of the home come in: it resolves (links included) inside
/// the home, outside wefton's data folder, and the red list refuses neither
/// it nor anything above it. The one function rows, links and `home open`
/// all ask; the data folder and the red list are required arguments, never
/// optional, so no caller can judge without the user's red list. The red
/// list wins over every row, always after links are resolved, for folders
/// and single files. `home` must be canonical.
pub fn may_come_in(home: &Path, path: &Path, data_dir: &Path) -> bool {
    let Ok(real) = path.canonicalize() else {
        return false;
    };
    if !real.starts_with(home) {
        return false;
    }
    let data = data_dir
        .canonicalize()
        .unwrap_or_else(|_| data_dir.to_owned());
    if real.starts_with(&data) {
        return false;
    }
    let Some(home_text) = home.to_str() else {
        return false;
    };
    projection_scan(home_text, data_dir, &real).is_ok()
}

/// Whether a skill folder (inside or outside `$HOME`) is clear of the red list:
/// neither the folder nor any ancestor is denied, it does not overlap wefton's
/// data folder, and no entry inside it is covered or left unsearched.
#[cfg(target_os = "linux")]
pub fn skill_folder_allowed(folder: &Path, data_dir: &Path) -> bool {
    let Ok(real) = folder.canonicalize() else {
        return false;
    };
    let data = data_dir
        .canonicalize()
        .unwrap_or_else(|_| data_dir.to_owned());
    if real.starts_with(&data) || data.starts_with(&real) {
        return false;
    }
    let mut homes = Vec::new();
    if let Some(home) = std::env::home_dir() {
        if let Ok(canon) = home.canonicalize()
            && let Some(text) = canon.to_str()
        {
            homes.push(text.to_owned());
        }
        if let Some(text) = home.to_str()
            && !homes.iter().any(|h| h == text)
        {
            homes.push(text.to_owned());
        }
    }
    matches!(
        scan_with_homes(&homes, &data, &real, &[]),
        Ok(judged) if judged.covers.is_empty() && judged.unsearched.is_empty()
    )
}

#[cfg(not(target_os = "linux"))]
pub fn skill_folder_allowed(_folder: &Path, _data_dir: &Path) -> bool {
    true
}

/// Whether `mask` (a host path with its kind, from [`projection_scan`])
/// covers `path`.
fn covered(masks: &[(PathBuf, bool)], path: &Path) -> bool {
    masks
        .iter()
        .any(|(root, directory)| root == path || (*directory && path.starts_with(root)))
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// Whether `name` can be an entry of the private bin folder: a plain file
/// name a shell can run.
fn entry_name(name: &str) -> Option<String> {
    (!name.is_empty()
        && name.len() <= 255
        && !name.contains(['/', '\0'])
        && !name.contains(char::is_control))
    .then(|| name.to_owned())
}

/// The programs directly inside `dir`: executable files and links to them, by
/// file name. Bounded.
fn dir_programs(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut programs = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return programs;
    };
    for entry in entries.flatten().take(256) {
        if programs.len() >= 256 {
            break;
        }
        let is_program = entry
            .file_type()
            .is_ok_and(|kind| kind.is_file() || kind.is_symlink())
            && is_executable(&entry.path());
        if is_program && let Some(name) = entry.file_name().to_str().and_then(entry_name) {
            programs.push((name, entry.path()));
        }
    }
    programs.sort();
    programs
}

/// The programs of one mounted tool folder: executables at its root (a
/// `dotnet` or `pnpm` standing alone) plus the files of its `bin`, `shims`
/// and `wrappers` folders — and, for `wrappers`, one level below, where rvm
/// keeps a folder per ruby. Links resolve later, against what is mounted.
/// Bounded: at most 6 levels deep, 512 entries per root. A folder that is a
/// link, and the package caches below a tool folder, are not entered.
fn row_programs(root: &Path) -> Vec<(String, PathBuf)> {
    let mut programs = dir_programs(root);
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut seen = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        if seen >= 512 || depth > 6 {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten().take(200) {
            seen += 1;
            if seen >= 512 {
                break;
            }
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() || !kind.is_dir() {
                continue;
            }
            let name = entry.file_name();
            if name == "bin" || name == "shims" || name == "wrappers" {
                programs.extend(dir_programs(&path));
                if name == "wrappers"
                    && let Ok(inner) = std::fs::read_dir(&path)
                {
                    for entry in inner.flatten().take(64) {
                        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                            programs.extend(dir_programs(&entry.path()));
                        }
                    }
                }
            } else if depth < 6
                && !matches!(
                    name.to_str(),
                    Some("pkg" | "cache" | "caches" | "repository" | "pkgs" | ".cache")
                )
            {
                stack.push((path, depth + 1));
            }
        }
    }
    programs.sort();
    programs.dedup();
    programs.truncate(1024);
    programs
}

fn note_left_out(plan: &mut ToolPlan, name: String, path: Option<PathBuf>, reason: &'static str) {
    if !name.is_empty() && plan.left_out.iter().any(|left| left.name == name) {
        return;
    }
    if plan.left_out.len() >= MAX_LEFT_OUT {
        if !plan
            .left_out
            .iter()
            .any(|left| left.reason == LEFT_TOO_MANY)
        {
            plan.left_out.push(LeftOut {
                name: String::new(),
                path: None,
                reason: LEFT_TOO_MANY,
            });
        }
        return;
    }
    plan.left_out.push(LeftOut { name, path, reason });
}

fn note_entry(plan: &mut ToolPlan, name: String, target: String) {
    if plan.entries.iter().any(|entry| entry.name == name) {
        return;
    }
    if plan.entries.len() >= MAX_ENTRIES {
        note_left_out(plan, String::new(), None, LEFT_TOO_MANY);
        return;
    }
    plan.entries.push(ToolEntry { name, target });
}

/// What of the home tools a launch gets. `home` should be canonical (it is
/// canonicalized here when it is not). The data folder is required: the
/// judged copies stand in it, and the red list is read from it. Turns mount
/// markers and scripts rows; checks also pass their command words so a check
/// names its own tools. Opened folders resolve against `opened`; `mode`
/// decides where their programs point. Never fails: what cannot be checked
/// is left out. The hold is dropped at once: only launches keep it.
pub fn plan(
    home: &Path,
    projects: &[PathBuf],
    check_words: &[&str],
    opened: &[PathBuf],
    mode: PlanMode,
    data_dir: &Path,
) -> ToolPlan {
    plan_held(home, projects, check_words, opened, mode, data_dir).0
}

/// [`plan`], keeping the holds on the mounted copies: a launch keeps them
/// until its sandbox ends, so no prune takes its tools.
pub fn plan_held(
    home: &Path,
    projects: &[PathBuf],
    check_words: &[&str],
    opened: &[PathBuf],
    mode: PlanMode,
    data_dir: &Path,
) -> (ToolPlan, CopyHold) {
    let mut plan = ToolPlan {
        mounts: Vec::new(),
        masks: Vec::new(),
        entries: Vec::new(),
        left_out: Vec::new(),
        rows: Vec::new(),
        skipped: Vec::new(),
        opening_refusals: Vec::new(),
    };
    let mut hold = CopyHold::empty();
    let Ok(home) = home.canonicalize() else {
        return (plan, hold);
    };
    let Some(home_text) = home.to_str().map(str::to_owned) else {
        return (plan, hold);
    };
    let data = data_dir
        .canonicalize()
        .unwrap_or_else(|_| data_dir.to_owned());
    let projects: Vec<PathBuf> = projects
        .iter()
        .filter_map(|project| project.canonicalize().ok())
        .collect();
    let rows = rows_for_projects(&projects, &home, check_words);
    let mut brought: HashMap<&str, (PathBuf, Vec<String>)> = HashMap::new();
    let mut refused: HashMap<&str, (&'static str, Option<TooLarge>)> = HashMap::new();
    for row in &rows {
        match ensure_row(&home, &home_text, &data, row) {
            RowEnsured::Brought(copy) => {
                for left in copy.left_out {
                    note_left_out(&mut plan, left.name, left.path, left.reason);
                }
                if let Some(held) = copy.held {
                    hold.push(held);
                }
                brought.insert(row.id, (copy.dir.clone(), copy.skipped_caches));
                plan.mounts.push(ToolMount {
                    host: copy.dir.clone(),
                    guest: format!("{GUEST_TOOLS}/{}", row.id),
                });
                for (name, guest) in copy.entries {
                    note_entry(&mut plan, name, guest);
                }
            }
            RowEnsured::Refused {
                reason,
                folders,
                too_large,
            } => {
                refused
                    .entry(row.id)
                    .and_modify(|known| {
                        if reason == ROW_RED_LISTED {
                            *known = (reason, None);
                        }
                    })
                    .or_insert((reason, too_large));
                for folder in folders {
                    if !plan.skipped.contains(&folder) {
                        plan.skipped.push(folder);
                    }
                }
            }
        }
    }
    // What `/usr/local` holds is there already; what the project uses of it gets a
    // name on PATH.
    let words: Vec<String> = projects
        .iter()
        .flat_map(|project| script_first_words(project))
        .collect();
    let used = |name: &str| {
        words.iter().any(|word| word == name)
            || check_words.contains(&name)
            || rows.iter().any(|row| row.commands.contains(&name))
    };
    for (name, program) in LOCAL_BINS
        .iter()
        .flat_map(|dir| dir_programs(Path::new(dir)))
        .filter(|(name, _)| used(name))
    {
        // A link out of `/usr` leads nowhere inside.
        if program
            .canonicalize()
            .is_ok_and(|real| real.starts_with("/usr"))
        {
            note_entry(&mut plan, name, program.display().to_string());
        }
    }
    plan_opened(&home, opened, mode, &data, &mut plan);
    plan_rows(
        &home,
        &projects,
        check_words,
        &rows,
        &brought,
        &refused,
        &mut plan,
    );
    (plan, hold)
}

/// The mounts and the environment for the home tools of one sandbox, by its
/// kind: the ONE function every sandbox kind asks. Worker, reviewer,
/// researcher, integrator and check get the same tools, from wefton's own
/// judged copies; the dispatcher gets none (it has no host view). `base_path`
/// is the `PATH` so far; the answer carries the full `PATH`, composed here,
/// once. `role` is the launch's role, or `"check"` for a check.
pub struct LaunchTools {
    /// The mount arguments (row copies, opened folders, the private bin).
    pub args: Vec<String>,
    /// The full `PATH` the sandbox gets: one `--setenv`, composed here.
    pub path: String,
    /// The plan behind them, for the launch record and the notice.
    pub plan: ToolPlan,
    /// The holds on the mounted copies: the launch keeps them until its
    /// sandbox ends, so no prune takes its tools.
    pub hold: CopyHold,
}

/// See [`tools_for_launch`]. Eight arguments because it is the one function:
/// every input a sandbox's tools depend on, in one place.
#[allow(clippy::too_many_arguments)]
pub fn tools_for_launch(
    role: &str,
    mode: PlanMode,
    home: &Path,
    projects: &[PathBuf],
    check_words: &[&str],
    opened: &[PathBuf],
    data_dir: &Path,
    base_path: &str,
) -> LaunchTools {
    if mode == PlanMode::Turn && role == "dispatcher" {
        return LaunchTools {
            args: Vec::new(),
            path: base_path.to_owned(),
            plan: ToolPlan {
                mounts: Vec::new(),
                masks: Vec::new(),
                entries: Vec::new(),
                left_out: Vec::new(),
                rows: Vec::new(),
                skipped: Vec::new(),
                opening_refusals: Vec::new(),
            },
            hold: CopyHold::empty(),
        };
    }
    let (plan, hold) = plan_held(home, projects, check_words, opened, mode, data_dir);
    let mut args = Vec::new();
    append_plan(&mut args, &plan);
    let path = if plan.entries.is_empty() {
        base_path.to_owned()
    } else {
        path_with_home_tools(base_path)
    };
    LaunchTools {
        args,
        path,
        plan,
        hold,
    }
}

/// One row's judged copy: where it stands, its bin entries (name and guest
/// place), what the copy left out and named, the caches it skipped, and the
/// shared hold on it (on Linux) that travels into the launch.
struct RowCopy {
    dir: PathBuf,
    entries: Vec<(String, String)>,
    left_out: Vec<LeftOut>,
    skipped_caches: Vec<String>,
    held: Option<std::fs::File>,
}

/// What `ensure_row` found: the row's copy, or why the row stays out with
/// the home folders it names.
enum RowEnsured {
    Brought(RowCopy),
    Refused {
        reason: &'static str,
        folders: Vec<PathBuf>,
        too_large: Option<TooLarge>,
    },
}

/// One lock per row inside the process: two threads building the same row
/// would otherwise delete each other's build folder (its name holds the
/// fingerprint and the process id only). Different rows build side by side.
#[cfg(target_os = "linux")]
static ROW_LOCKS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<std::sync::Mutex<()>>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// The lock of one row, created on first use. A poisoned lock is taken
/// over: a panicked build left nothing behind that a new one cannot redo.
#[cfg(target_os = "linux")]
fn row_lock(id: &str) -> std::sync::Arc<std::sync::Mutex<()>> {
    let mut locks = ROW_LOCKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    locks
        .entry(id.to_owned())
        .or_insert_with(|| std::sync::Arc::new(std::sync::Mutex::new(())))
        .clone()
}

/// The row's copy in the store, built if the fingerprint says the sources
/// changed. `home` and `data` must be canonical. Never fails loudly: any
/// refusal or mishap names the row's folders as refused, unchecked, or too
/// large. Off Linux there is no store (no sandbox mounts it): the row is
/// judged in place and its entries enumerated from the home, read-only.
fn ensure_row(home: &Path, home_text: &str, data: &Path, row: &'static ToolRow) -> RowEnsured {
    let folders: Vec<PathBuf> = row
        .folders
        .iter()
        .map(|folder| home.join(folder))
        .filter(|host| {
            // A tool folder that is a link to another place is left out.
            host.canonicalize().ok().as_deref() == Some(host.as_path()) && host.is_dir()
        })
        .collect();
    if folders.is_empty() {
        return RowEnsured::Refused {
            reason: ROW_NOT_CHECKED,
            folders: Vec::new(),
            too_large: None,
        };
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = home_text;
        judge_in_place(home, data, row, &folders)
    }
    #[cfg(target_os = "linux")]
    {
        // One builder per row inside the process; the guard covers the
        // check, the build, the switch and the prune.
        let lock = row_lock(row.id);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        ensure_row_copy(home, home_text, data, row, &folders)
    }
}

/// Off Linux: judge each folder in place (the red list is empty there) and
/// enumerate entries from the home itself. Nothing is copied, nothing is
/// mounted; the rows, the entries and the notice still answer.
#[cfg(not(target_os = "linux"))]
fn judge_in_place(
    home: &Path,
    data: &Path,
    row: &'static ToolRow,
    folders: &[PathBuf],
) -> RowEnsured {
    let guest_base = format!("{GUEST_TOOLS}/{}", row.id);
    let mut entries = Vec::new();
    let mut left_out = Vec::new();
    for folder in folders {
        for (name, host) in row_programs(folder) {
            let resolved = host.canonicalize().unwrap_or_else(|_| host.clone());
            if let Ok(relative) = resolved.strip_prefix(folder) {
                entries.push((
                    name,
                    format!(
                        "{guest_base}/{}/{}",
                        folder_name(folder, home),
                        relative.display()
                    ),
                ));
            } else if resolved.starts_with(home) && !resolved.starts_with(data) {
                // A link out to another admitted place: the entry keeps the
                // link's own guest place, as the copy would hold the file.
                if let Ok(relative) = host.strip_prefix(folder) {
                    entries.push((
                        name,
                        format!(
                            "{guest_base}/{}/{}",
                            folder_name(folder, home),
                            relative.display()
                        ),
                    ));
                }
            } else {
                left_out.push(LeftOut {
                    name,
                    path: Some(host),
                    reason: LEFT_NOT_ADMITTED,
                });
            }
        }
        if row.id == "localbin" {
            // Links to nothing admittable are not programs, so the walk
            // above never sees them: name them as the copy would.
            let Ok(direct) = std::fs::read_dir(folder) else {
                continue;
            };
            for child in direct.flatten().take(256) {
                if !child.file_type().is_ok_and(|kind| kind.is_symlink()) {
                    continue;
                }
                let Some(name) = child.file_name().to_str().and_then(entry_name) else {
                    continue;
                };
                if entries.iter().any(|(known, _)| known == &name) {
                    continue;
                }
                let path = child.path();
                let reason = match path.canonicalize() {
                    Err(_) => LEFT_NOT_ADMITTED,
                    Ok(real) if !real.starts_with(home) => LEFT_NOT_ADMITTED,
                    Ok(real) if real.starts_with(data) => LEFT_RED_LIST,
                    Ok(real) if may_come_in(home, &real, data) => LEFT_NOT_ADMITTED,
                    Ok(_) => LEFT_RED_LIST,
                };
                left_out.push(LeftOut {
                    name,
                    path: Some(path),
                    reason,
                });
            }
        }
    }
    entries.sort();
    entries.dedup();
    RowEnsured::Brought(RowCopy {
        dir: folders[0].clone(),
        entries,
        left_out,
        skipped_caches: Vec::new(),
        held: None,
    })
}

/// The home-relative folder name for a guest path.
#[cfg(not(target_os = "linux"))]
fn folder_name(folder: &Path, home: &Path) -> String {
    folder
        .strip_prefix(home)
        .map(|relative| relative.display().to_string())
        .unwrap_or_default()
}

/// A row's judged copy on Linux: reuse the fingerprint's copy when it is
/// still right, else measure first, then build a new one beside the old and
/// switch. Running sandboxes keep the old one through their mounts; old
/// copies go with the size limits.
#[cfg(target_os = "linux")]
fn ensure_row_copy(
    home: &Path,
    home_text: &str,
    data: &Path,
    row: &'static ToolRow,
    folders: &[PathBuf],
) -> RowEnsured {
    let refused = |reason: &'static str| RowEnsured::Refused {
        reason,
        folders: folders.to_vec(),
        too_large: None,
    };
    let too_large = |details: TooLarge| RowEnsured::Refused {
        reason: ROW_TOO_LARGE,
        folders: folders.to_vec(),
        too_large: Some(details),
    };
    // Every folder is scanned before anything is copied: one refused folder
    // refuses the row, and its covers judge every file while copying.
    let mut covers: Vec<(PathBuf, bool)> = Vec::new();
    for folder in folders {
        match projection_scan(home_text, data, folder) {
            Ok(masks) => {
                for (path, directory) in masks {
                    covers.push((path, directory));
                }
            }
            Err(reason) => return refused(reason),
        }
    }
    let fingerprint = row_fingerprint(home, data, row, folders);
    let row_dir = data.join(STORE_DIR).join(row.id);
    let row_limit = max_row_copy_bytes();
    let store_limit = max_store_bytes();
    let current = row_dir.join(&fingerprint);
    // Reuse holds the copy shared first: the hold proves the copy survived
    // until now, and travels into the launch with it. Without a hold the
    // copy went while waiting, and the row is rebuilt below.
    if let Some((held, record)) = held_copy(&row_dir, &fingerprint) {
        return RowEnsured::Brought(RowCopy {
            dir: current.clone(),
            entries: copy_entries(row.id, &current, folders, home),
            left_out: record.left_out,
            skipped_caches: record.skipped_caches,
            held: Some(held),
        });
    }
    // A remembered refusal under the same signature: neither measured nor
    // copied again until the sources change. A fitting copy above always
    // wins: it proves the row fits. A store-wide refusal is re-checked
    // against the copy records alone, since other rows shrink. A refusal
    // under another limit is not one: the environment may have raised it
    // since, so the launch measures again.
    if let Some(record) = read_too_large(&row_dir, &fingerprint) {
        let limit = if record.store { store_limit } else { row_limit };
        if record.limit == limit
            && (!record.store || store_overflow(&row_dir, record.row_bytes, store_limit))
        {
            return too_large(record.details());
        }
    }
    // Measure first (metadata only, stopping past the limit), so a large
    // row is refused before a single byte is copied; the copy then only
    // writes what fits, and its own checks stay as the backstop.
    let caches: Vec<PathBuf> = row.caches.iter().map(|cache| home.join(cache)).collect();
    let cache_limit = max_cache_copy_bytes();
    let (tool_bytes, cache_bytes) = match measure_row(
        home,
        folders,
        &caches,
        &covers,
        data,
        row_limit,
        cache_limit,
    ) {
        Ok(measured) => measured,
        Err(stop) => {
            let details = TooLarge {
                folder: stop.folder,
                bytes: stop.bytes,
                limit: row_limit,
                store: false,
            };
            write_too_large(&row_dir, &fingerprint, &details, stop.bytes);
            return too_large(details);
        }
    };
    // The store-wide limit is enforced before any byte is copied too — but
    // the tools come first: only tools that alone overflow the store refuse
    // the row and are remembered. Caches that would overflow it are left out
    // instead, and named: the interpreter is always there.
    if store_overflow(&row_dir, tool_bytes, store_limit) {
        let details = TooLarge {
            folder: folders
                .first()
                .cloned()
                .unwrap_or_else(|| data.join(STORE_DIR)),
            bytes: store_total(&row_dir, tool_bytes),
            limit: store_limit,
            store: true,
        };
        write_too_large(&row_dir, &fingerprint, &details, tool_bytes);
        return too_large(details);
    }
    let caches_fit_store = !store_overflow(
        &row_dir,
        tool_bytes.saturating_add(cache_bytes),
        store_limit,
    );
    let fresh = match build_row_copy(
        home,
        data,
        row,
        folders,
        &covers,
        &fingerprint,
        row_limit,
        if caches_fit_store { cache_limit } else { 0 },
    ) {
        Ok(fresh) => fresh,
        Err(reason) => return refused(reason),
    };
    // Backstop for what changed while copying: when the store grew under
    // this build, the tools are rebuilt alone before anything is refused.
    // A copy that would overflow the store now is discarded, but not
    // remembered — the next launch measures the store as it is then.
    let fresh =
        if store_overflow(&row_dir, fresh.bytes, store_limit) && fresh.bytes > fresh.tool_bytes {
            let _ = std::fs::remove_dir_all(&fresh.dir);
            match build_row_copy(
                home,
                data,
                row,
                folders,
                &covers,
                &fingerprint,
                row_limit,
                0,
            ) {
                Ok(rebuilt) => rebuilt,
                Err(reason) => return refused(reason),
            }
        } else {
            fresh
        };
    if store_overflow(&row_dir, fresh.bytes, store_limit) {
        let _ = std::fs::remove_dir_all(&fresh.dir);
        return too_large(TooLarge {
            folder: folders
                .first()
                .cloned()
                .unwrap_or_else(|| data.join(STORE_DIR)),
            bytes: fresh.bytes,
            limit: store_limit,
            store: true,
        });
    }
    // The hold goes on before the switch and travels into the launch: from
    // here until the sandbox ends, no prune takes this copy, at any limit.
    // The lock is shared, so a parallel build of the same fingerprint holds
    // it too, and either switch winner stays held.
    let Some(held) = lock_shared(&row_dir, &fingerprint) else {
        let _ = std::fs::remove_dir_all(&fresh.dir);
        return refused(ROW_NOT_CHECKED);
    };
    if std::fs::rename(&fresh.dir, &current).is_err() {
        // Another launch switched first, or the store is unwritable: use
        // whatever is there now, else name the row unchecked. The hold is
        // already on the fingerprint's lock, winner or not, and it kept
        // every prune off while waiting.
        let _ = std::fs::remove_dir_all(&fresh.dir);
        if let Some(record) = read_copy_record(&row_dir, &fingerprint)
            && record.fingerprint == fingerprint
            && current.is_dir()
        {
            return RowEnsured::Brought(RowCopy {
                dir: current.clone(),
                entries: copy_entries(row.id, &current, folders, home),
                left_out: record.left_out,
                skipped_caches: record.skipped_caches,
                held: Some(held),
            });
        }
        return refused(ROW_NOT_CHECKED);
    }
    prune_row(&row_dir, &fingerprint);
    prune_store(&data.join(STORE_DIR));
    let dir = row_dir.join(&fingerprint);
    let entries = copy_entries(row.id, &dir, folders, home);
    RowEnsured::Brought(RowCopy {
        dir,
        entries,
        left_out: fresh.left_out,
        skipped_caches: fresh.skipped_caches,
        held: Some(held),
    })
}

/// Where a measure stopped past a limit: the folder walked then, and the
/// sum of sizes then. Past the entries bound the size is unknown, so it
/// reads just over the row limit: at least that large.
#[cfg(target_os = "linux")]
struct MeasureStop {
    folder: PathBuf,
    bytes: u64,
}

/// The bytes one cache root would add, metadata only, stopping past `left`:
/// over means the root does not fit and is skipped whole. Mirrors the
/// copy's admission exactly (covered paths and the data folder are not
/// counted; a link counts its target only when the copy would copy it), so
/// the measure and the copy admit the same roots. Bounded; a folder that
/// cannot be read is skipped. `home` must be canonical.
#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
fn cache_root_total(
    root: &Path,
    folders: &[PathBuf],
    covers: &[(PathBuf, bool)],
    data: &Path,
    home: &Path,
    left: u64,
) -> u64 {
    let mut total = 0u64;
    let mut seen = 0usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > MAX_COPY_ENTRIES {
                return left.saturating_add(1);
            }
            let from = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if covered(covers, &from) {
                continue;
            }
            if kind.is_symlink() {
                let Ok(real) = from.canonicalize() else {
                    continue;
                };
                let inside = folders.iter().any(|root| real.starts_with(root));
                if !inside
                    && real.is_file()
                    && is_executable(&real)
                    && real.starts_with(home)
                    && !real.starts_with(data)
                    && !covered(covers, &real)
                    && let Ok(size) = real.metadata().map(|info| info.len())
                {
                    total = total.saturating_add(size);
                    if total > left {
                        return total;
                    }
                }
                continue;
            }
            if kind.is_dir() {
                stack.push(from);
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            let Ok(real) = from.canonicalize() else {
                continue;
            };
            if real.starts_with(data) || covered(covers, &real) {
                continue;
            }
            if let Ok(size) = real.metadata().map(|info| info.len()) {
                total = total.saturating_add(size);
                if total > left {
                    return total;
                }
            }
        }
    }
    total
}

/// The sums of the sizes the row's copy would hold, tools and caches apart:
/// metadata only, stopping as soon as the row limit is passed by the tools.
/// Nothing is written to learn that a row does not fit. Tools count against
/// the row limit; caches are counted apart, against their own purse, and a
/// cache root that does not fit is skipped whole — a big cache never refuses
/// the tools. The walk mirrors the copy's admission (covered paths and the
/// data folder are not counted; a link counts its target only when the copy
/// would copy it, an over-estimate the copy then settles), with the same
/// entries bound the copy enforces, apart for tools and caches. A folder
/// that cannot be read is skipped: the copy's own checks are the backstop
/// for what the measure misses. `home` must be canonical.
#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
fn measure_row(
    home: &Path,
    folders: &[PathBuf],
    caches: &[PathBuf],
    covers: &[(PathBuf, bool)],
    data: &Path,
    row_limit: u64,
    cache_limit: u64,
) -> Result<(u64, u64), MeasureStop> {
    let mut tool_bytes = 0u64;
    let mut cache_bytes = 0u64;
    let mut tool_seen = 0usize;
    let mut cache_seen = 0usize;
    let mut skipped_roots: HashSet<PathBuf> = HashSet::new();
    for folder in folders {
        // A folder that is itself a cache root is admitted or skipped whole.
        let folder_root = caches.iter().find(|root| *root == folder).cloned();
        if let Some(root) = &folder_root
            && cache_root_total(
                folder,
                folders,
                covers,
                data,
                home,
                cache_limit.saturating_sub(cache_bytes),
            ) > cache_limit.saturating_sub(cache_bytes)
        {
            skipped_roots.insert(root.clone());
            continue;
        }
        let mut stack = vec![(folder.clone(), folder_root)];
        while let Some((dir, cache)) = stack.pop() {
            if cache
                .as_ref()
                .is_some_and(|root| skipped_roots.contains(root))
            {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                if cache.is_some() {
                    cache_seen += 1;
                    if cache_seen > MAX_COPY_ENTRIES {
                        skipped_roots.insert(cache.clone().expect("inside a cache"));
                        continue;
                    }
                } else {
                    tool_seen += 1;
                    if tool_seen > MAX_COPY_ENTRIES {
                        return Err(MeasureStop {
                            folder: folder.clone(),
                            bytes: row_limit.saturating_add(1),
                        });
                    }
                }
                let from = entry.path();
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if covered(covers, &from) {
                    continue;
                }
                // A cache root below a tool folder is admitted or skipped
                // whole, in table order, so the verdict is deterministic.
                if kind.is_dir()
                    && cache.is_none()
                    && let Some(root) = caches.iter().find(|root| *root == &from)
                {
                    let left = cache_limit.saturating_sub(cache_bytes);
                    if cache_root_total(&from, folders, covers, data, home, left) > left {
                        skipped_roots.insert((*root).clone());
                    } else {
                        stack.push((from, Some((*root).clone())));
                    }
                    continue;
                }
                if kind.is_symlink() {
                    // Inside the copied tree a link stays a link: no bytes.
                    // Out of it, only an admitted program is copied as a
                    // file; anything else is left out, like the copy.
                    let Ok(real) = from.canonicalize() else {
                        continue;
                    };
                    let inside = folders.iter().any(|root| real.starts_with(root));
                    if !inside
                        && real.is_file()
                        && is_executable(&real)
                        && real.starts_with(home)
                        && !real.starts_with(data)
                        && !covered(covers, &real)
                        && let Ok(size) = real.metadata().map(|info| info.len())
                    {
                        if let Some(root) = &cache {
                            cache_bytes = cache_bytes.saturating_add(size);
                            if cache_bytes > cache_limit {
                                // Only a concurrent growth gets here: the
                                // root was admitted by its measured total.
                                skipped_roots.insert(root.clone());
                            }
                        } else {
                            tool_bytes = tool_bytes.saturating_add(size);
                            if tool_bytes > row_limit {
                                return Err(MeasureStop {
                                    folder: folder.clone(),
                                    bytes: tool_bytes,
                                });
                            }
                        }
                    }
                    continue;
                }
                if kind.is_dir() {
                    stack.push((from, cache.clone()));
                    continue;
                }
                if !kind.is_file() {
                    continue;
                }
                let Ok(real) = from.canonicalize() else {
                    continue;
                };
                if real.starts_with(data) || covered(covers, &real) {
                    continue;
                }
                if let Ok(size) = real.metadata().map(|info| info.len()) {
                    if let Some(root) = &cache {
                        cache_bytes = cache_bytes.saturating_add(size);
                        if cache_bytes > cache_limit {
                            skipped_roots.insert(root.clone());
                        }
                    } else {
                        tool_bytes = tool_bytes.saturating_add(size);
                        if tool_bytes > row_limit {
                            return Err(MeasureStop {
                                folder: folder.clone(),
                                bytes: tool_bytes,
                            });
                        }
                    }
                }
            }
        }
    }
    Ok((tool_bytes, cache_bytes))
}

/// A remembered too-large answer beside the row's copies:
/// `<row>/<fingerprint>.refused.json`. The same signature as a copied row:
/// while the sources (and the red list, and the table) are unchanged, the
/// next launch refuses without measuring or copying again.
#[cfg(target_os = "linux")]
const REFUSED_SUFFIX: &str = ".refused.json";

/// A remembered too-large answer as the store keeps it: `bytes` is what
/// the leader hears (the row's sum, or the store's total with the row);
/// `row_bytes` is the row's own sum, which re-checks a store-wide refusal
/// against the store as it is now.
#[cfg(target_os = "linux")]
#[derive(serde::Serialize, serde::Deserialize)]
struct RefusedRecord {
    fingerprint: String,
    store: bool,
    folder: PathBuf,
    bytes: u64,
    limit: u64,
    row_bytes: u64,
}

#[cfg(target_os = "linux")]
impl RefusedRecord {
    fn details(&self) -> TooLarge {
        TooLarge {
            folder: self.folder.clone(),
            bytes: self.bytes,
            limit: self.limit,
            store: self.store,
        }
    }
}

/// A remembered refusal under `fingerprint`, if one is recorded. Any
/// unreadable record, or another signature, means no refusal: the launch
/// measures again.
#[cfg(target_os = "linux")]
fn read_too_large(row_dir: &Path, fingerprint: &str) -> Option<RefusedRecord> {
    let bytes = std::fs::read(row_dir.join(format!("{fingerprint}{REFUSED_SUFFIX}"))).ok()?;
    if bytes.len() > 1024 * 1024 {
        return None;
    }
    let record: RefusedRecord = serde_json::from_slice(&bytes).ok()?;
    if record.fingerprint != fingerprint {
        return None;
    }
    Some(record)
}

/// Remember a too-large answer under the row's signature, written aside and
/// renamed over, so a crash never leaves a torn record. Best effort: when
/// it cannot be written, the next launch measures again. Refusals of older
/// signatures go with it. `row_bytes` is the row's own measured sum, for
/// re-checking a store-wide refusal without measuring again.
#[cfg(target_os = "linux")]
fn write_too_large(row_dir: &Path, fingerprint: &str, details: &TooLarge, row_bytes: u64) {
    static TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if std::fs::create_dir_all(row_dir).is_err() {
        return;
    }
    let record = RefusedRecord {
        fingerprint: fingerprint.to_owned(),
        store: details.store,
        folder: details.folder.clone(),
        bytes: details.bytes,
        limit: details.limit,
        row_bytes,
    };
    let Ok(json) = serde_json::to_vec(&record) else {
        return;
    };
    let unique = TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = row_dir.join(format!(
        ".refused-{fingerprint}-{}-{unique}.tmp",
        std::process::id()
    ));
    if std::fs::write(&tmp, json).is_err() {
        return;
    }
    let current = format!("{fingerprint}{REFUSED_SUFFIX}");
    if std::fs::rename(&tmp, row_dir.join(&current)).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    if let Ok(entries) = std::fs::read_dir(row_dir) {
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if name != current && name.ends_with(REFUSED_SUFFIX) {
                // A refusal of an older signature: useless now.
                let _ = std::fs::remove_file(entry.path());
            } else if name.starts_with(".refused-") && name.ends_with(".tmp") {
                // The leftover of a crashed write; a live one is fresh.
                let old = entry.metadata().is_ok_and(|info| {
                    info.modified().is_ok_and(|time| {
                        time.elapsed()
                            .is_ok_and(|age| age > std::time::Duration::from_secs(3600))
                    })
                });
                if old {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }
}

/// The cheap fingerprint of a row's sources: the row and its table folders,
/// the paths, sizes and change times of the row's own top levels (installs
/// and removals change names there), the red list (built-in, the user's, and
/// the data folder the `@data` rules derive from), the home, and every
/// cache's summary (number of files, sum of sizes, newest change time). A
/// newly fetched dependency changes one of the three, so the next start
/// rebuilds and the sandbox reads a fresh cache. `home` and `data` must be
/// canonical. Metadata only, bounded, deterministic.
#[cfg(target_os = "linux")]
fn row_fingerprint(home: &Path, data: &Path, row: &'static ToolRow, folders: &[PathBuf]) -> String {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new();
    hash.update(b"home-tools-copy-v3\n");
    hash.update(row.id.as_bytes());
    for folder in row.folders {
        hash.update(b"\n");
        hash.update(folder.as_bytes());
    }
    for cache in row.caches {
        hash.update(b"\n");
        hash.update(cache.as_bytes());
    }
    // The red list: a list that grew rebuilds every copy.
    hash.update(super::red_list_rules::CATALOGUE.as_bytes());
    hash.update(b"\n");
    let user = std::fs::read(data.join(super::user_red_list::RED_LIST_FILE)).unwrap_or_default();
    hash.update((user.len() as u64).to_be_bytes());
    hash.update(&user);
    hash.update(data.as_os_str().as_encoded_bytes());
    hash.update(home.as_os_str().as_encoded_bytes());
    // The caches apart, in table order, so the budgeted subset is the same
    // every launch: the tools below skip them, and their summaries here
    // decide freshness instead.
    let caches: Vec<PathBuf> = row.caches.iter().map(|cache| home.join(cache)).collect();
    let mut cache_seen = 0usize;
    for cache in &caches {
        let (files, bytes, newest) = cache_summary(cache, &mut cache_seen);
        hash.update(files.to_be_bytes());
        hash.update(bytes.to_be_bytes());
        hash.update(newest.0.to_be_bytes());
        hash.update(newest.1.to_be_bytes());
    }
    // The row's own top levels, sorted so the walk is deterministic.
    let mut seen = 0usize;
    let mut stack: Vec<(PathBuf, u32)> = folders
        .iter()
        .filter(|folder| !caches.iter().any(|cache| folder.starts_with(cache)))
        .map(|folder| (folder.clone(), 0))
        .collect();
    while let Some((dir, depth)) = stack.pop() {
        if seen >= MAX_FINGERPRINT_ENTRIES || depth > FINGERPRINT_DEPTH {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        // Sorted first, so the budgeted subset is the same every launch.
        let mut names: Vec<_> = entries.flatten().collect();
        names.sort_by_key(|entry| entry.file_name());
        for entry in names {
            if seen >= MAX_FINGERPRINT_ENTRIES {
                break;
            }
            let path = entry.path();
            if caches
                .iter()
                .any(|cache| path == *cache || path.starts_with(cache))
            {
                continue;
            }
            seen += 1;
            if let Ok(relative) = path.strip_prefix(home) {
                hash.update(relative.as_os_str().as_encoded_bytes());
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            // A new version is a new name; a replaced tool is a new size or
            // change time; a retargeted link is a new target.
            if kind.is_symlink() {
                hash.update(b"l");
                if let Ok(target) = std::fs::read_link(&path) {
                    hash.update(target.as_os_str().as_encoded_bytes());
                }
            } else if kind.is_dir() {
                hash.update(b"d");
                if depth < FINGERPRINT_DEPTH {
                    stack.push((path, depth + 1));
                }
            } else if kind.is_file() {
                hash.update(b"f");
            } else {
                hash.update(b"s");
            }
            if let Ok(info) = entry.metadata() {
                use std::os::unix::fs::MetadataExt;
                hash.update(info.size().to_be_bytes());
                hash.update(info.mtime().to_be_bytes());
                hash.update(info.mtime_nsec().to_be_bytes());
                hash.update(info.mode().to_be_bytes());
            }
        }
    }
    hash.update(seen.to_be_bytes());
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// One cache root's summary for the fingerprint: number of regular files,
/// sum of their sizes, and the newest change time seen. Metadata only, no
/// link followed, bounded by the `seen` budget shared across the row's
/// caches: past it the summary saturates, and a change beyond the budget
/// does not rebuild the copy. A missing root summarizes zero, so an
/// appearing cache rebuilds too.
#[cfg(target_os = "linux")]
fn cache_summary(root: &Path, seen: &mut usize) -> (u64, u64, (i64, i64)) {
    use std::os::unix::fs::MetadataExt;
    let mut files = 0u64;
    let mut bytes = 0u64;
    let mut newest = (0i64, 0i64);
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if *seen >= MAX_CACHE_FINGERPRINT_ENTRIES {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if *seen >= MAX_CACHE_FINGERPRINT_ENTRIES {
                break;
            }
            *seen += 1;
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                stack.push(entry.path());
            }
            // Links are never followed: their targets are walked as
            // themselves when they stand below the root.
            let Ok(info) = entry.path().symlink_metadata() else {
                continue;
            };
            if kind.is_file() {
                files = files.saturating_add(1);
                bytes = bytes.saturating_add(info.len());
            }
            newest = newest.max((info.mtime(), info.mtime_nsec()));
        }
    }
    (files, bytes, newest)
}

/// One left-out entry as the copy records it.
#[cfg(target_os = "linux")]
#[derive(serde::Serialize, serde::Deserialize)]
struct RecordedLeftOut {
    name: String,
    path: Option<PathBuf>,
    reason: String,
}

/// The copy's record: what fingerprint it holds, how large it is, what it
/// left out and named, and the caches it skipped. Only a complete record
/// makes a copy reusable.
#[cfg(target_os = "linux")]
#[derive(serde::Serialize, serde::Deserialize)]
struct CopyRecord {
    fingerprint: String,
    bytes: u64,
    entries: usize,
    skipped_special: usize,
    left_out: Vec<RecordedLeftOut>,
    skipped_caches: Vec<String>,
}

/// The record beside one copy.
#[cfg(target_os = "linux")]
fn record_path(row_dir: &Path, fingerprint: &str) -> PathBuf {
    row_dir.join(format!("{fingerprint}{COPY_SUFFIX}"))
}

/// The lock file beside one copy.
#[cfg(target_os = "linux")]
fn lock_path(row_dir: &Path, fingerprint: &str) -> PathBuf {
    row_dir.join(format!("{fingerprint}{LOCK_SUFFIX}"))
}

#[cfg(target_os = "linux")]
fn read_copy_record(row_dir: &Path, fingerprint: &str) -> Option<CopyRecordFile> {
    let bytes = std::fs::read(record_path(row_dir, fingerprint)).ok()?;
    if bytes.len() > 1024 * 1024 {
        return None;
    }
    let record: CopyRecord = serde_json::from_slice(&bytes).ok()?;
    Some(CopyRecordFile {
        fingerprint: record.fingerprint,
        skipped_caches: record.skipped_caches,
        left_out: record
            .left_out
            .into_iter()
            .map(|left| LeftOut {
                name: left.name,
                path: left.path,
                reason: match left.reason.as_str() {
                    LEFT_RED_LIST => LEFT_RED_LIST,
                    LEFT_ROW_NOT_USED => LEFT_ROW_NOT_USED,
                    LEFT_TOO_MANY => LEFT_TOO_MANY,
                    _ => LEFT_NOT_ADMITTED,
                },
            })
            .collect(),
    })
}

/// A copy record as the launch uses it.
#[cfg(target_os = "linux")]
struct CopyRecordFile {
    fingerprint: String,
    left_out: Vec<LeftOut>,
    skipped_caches: Vec<String>,
}

/// A freshly built copy, before the switch.
#[cfg(target_os = "linux")]
struct FreshCopy {
    dir: PathBuf,
    bytes: u64,
    tool_bytes: u64,
    left_out: Vec<LeftOut>,
    skipped_caches: Vec<String>,
}

/// A sandbox's hold on the row copies it mounts: one shared kernel lock per
/// copy, held by the host process that started the sandbox until the sandbox
/// ends. The descriptors are never passed into the sandbox (close-on-exec),
/// and a crash releases every hold with its descriptors. Pruning takes the
/// exclusive lock without waiting, so a held copy is never pruned, at any
/// limit. Empty off Linux, where no sandbox mounts copies.
#[derive(Debug)]
pub struct CopyHold {
    files: Vec<std::fs::File>,
}

impl CopyHold {
    pub fn empty() -> Self {
        Self { files: Vec::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    fn push(&mut self, file: std::fs::File) {
        self.files.push(file);
    }
}

/// The shared lock on one copy's lock file, opened or created beside the
/// copy. The kernel waits out a pruning process; pruning never waits, so
/// nothing deadlocks. The caller checks the copy itself afterwards: a copy
/// pruned while waiting is not held.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn lock_shared(row_dir: &Path, fingerprint: &str) -> Option<std::fs::File> {
    lock_shared_open(row_dir, fingerprint, true)
}

/// The shared lock on one copy's lock file, opened only: reuse never
/// creates a lock for a copy that was never built.
#[cfg(target_os = "linux")]
fn lock_existing(row_dir: &Path, fingerprint: &str) -> Option<std::fs::File> {
    lock_shared_open(row_dir, fingerprint, false)
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn lock_shared_open(row_dir: &Path, fingerprint: &str, create: bool) -> Option<std::fs::File> {
    use std::os::unix::io::AsRawFd;
    let file = std::fs::OpenOptions::new()
        .create(create)
        .truncate(false)
        .write(true)
        .open(lock_path(row_dir, fingerprint))
        .ok()?;
    loop {
        // SAFETY: flock on a descriptor this function owns; synchronous,
        // touches no Rust memory.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH) } == 0 {
            return Some(file);
        }
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return None;
        }
    }
}

/// One copy held shared, proved still the fingerprint's: the folder is there
/// and the record beside it names this fingerprint. Anything else means the
/// copy went while waiting, and there is no hold.
#[cfg(target_os = "linux")]
fn held_copy(row_dir: &Path, fingerprint: &str) -> Option<(std::fs::File, CopyRecordFile)> {
    let held = lock_existing(row_dir, fingerprint)?;
    if !row_dir.join(fingerprint).is_dir() {
        return None;
    }
    let record = read_copy_record(row_dir, fingerprint)?;
    if record.fingerprint != fingerprint {
        return None;
    }
    Some((held, record))
}

/// Build the row's copy beside the old one: every folder judged while it is
/// copied, by the one function. Only regular files, folders, and links that
/// stay inside the copied tree (made relative); a link that leads out stays
/// a link when its target is a program the sandbox sees at the same path,
/// becomes a copied file when its target is an admitted program in the home,
/// else it is left out and named; never sockets, pipes, devices, never
/// anything inside wefton's data folder, never set-uid bits. Only what fits
/// is copied: each file's size is checked before its first byte is written.
/// Tools count against the row limit; caches are counted apart, against
/// their own purse, and what does not fit is skipped and named. `home` and
/// `data` must be canonical.
#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
fn build_row_copy(
    home: &Path,
    data: &Path,
    row: &'static ToolRow,
    folders: &[PathBuf],
    covers: &[(PathBuf, bool)],
    fingerprint: &str,
    row_limit: u64,
    cache_limit: u64,
) -> Result<FreshCopy, &'static str> {
    let row_dir = data.join(STORE_DIR).join(row.id);
    if std::fs::create_dir_all(&row_dir).is_err() {
        return Err(ROW_NOT_CHECKED);
    }
    // Crashed builds leave `.new-*` and `.copy-*.tmp` behind; only old ones
    // go (a live build of another launch keeps its own).
    if let Ok(entries) = std::fs::read_dir(&row_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let stale_build = entry.file_name().to_str().is_some_and(|name| {
                name.starts_with(".new-") || (name.starts_with(".copy-") && name.ends_with(".tmp"))
            });
            let old = stale_build
                && entry.metadata().is_ok_and(|info| {
                    info.modified().is_ok_and(|time| {
                        time.elapsed()
                            .is_ok_and(|age| age > std::time::Duration::from_secs(3600))
                    })
                });
            if old {
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    let _ = std::fs::remove_dir_all(&path);
                } else {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
    let fresh = row_dir.join(format!(".new-{fingerprint}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&fresh);
    if std::fs::create_dir_all(&fresh).is_err() {
        return Err(ROW_NOT_CHECKED);
    }
    let failed = |fresh: &Path| {
        let _ = std::fs::remove_dir_all(fresh);
    };
    // Tools count against the row limit; caches are counted apart, against
    // their own purse, and what does not fit is skipped and named — a big
    // cache never refuses the tools.
    let mut tool_bytes = 0u64;
    let mut cache_bytes = 0u64;
    let mut tool_seen = 0usize;
    let mut cache_seen = 0usize;
    let mut skipped_special = 0usize;
    let mut left_out: Vec<LeftOut> = Vec::new();
    let mut cache_skipped: Vec<PathBuf> = Vec::new();
    let mut skipped_roots: HashSet<PathBuf> = HashSet::new();
    let mut note = |name: String, path: Option<PathBuf>, reason: &'static str| {
        if left_out.len() < MAX_LEFT_OUT
            && !left_out
                .iter()
                .any(|left: &LeftOut| left.name == name && left.reason == reason)
        {
            left_out.push(LeftOut { name, path, reason });
        }
    };
    let cache_roots: Vec<PathBuf> = row.caches.iter().map(|cache| home.join(cache)).collect();
    for folder in folders {
        let Some(name) = folder.strip_prefix(home).ok() else {
            failed(&fresh);
            return Err(ROW_NOT_CHECKED);
        };
        // A folder that is itself a cache root is admitted or skipped whole.
        let folder_root = cache_roots.iter().find(|root| *root == folder).cloned();
        if let Some(root) = &folder_root
            && cache_root_total(
                folder,
                folders,
                covers,
                data,
                home,
                cache_limit.saturating_sub(cache_bytes),
            ) > cache_limit.saturating_sub(cache_bytes)
        {
            skipped_roots.insert(root.clone());
            cache_skipped.push(root.clone());
            continue;
        }
        let dest = fresh.join(name);
        if std::fs::create_dir_all(&dest).is_err() {
            failed(&fresh);
            return Err(ROW_NOT_CHECKED);
        }
        // The roots of this row's copied tree: a link is inside when its
        // target stands below one of them.
        let roots: Vec<PathBuf> = folders.to_vec();
        let mut stack = vec![(folder.clone(), dest, folder_root)];
        while let Some((source, target, cache)) = stack.pop() {
            if cache
                .as_ref()
                .is_some_and(|root| skipped_roots.contains(root))
            {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&source) else {
                continue;
            };
            for entry in entries.flatten() {
                if cache.is_some() {
                    cache_seen += 1;
                    if cache_seen > MAX_COPY_ENTRIES {
                        let root = cache.clone().expect("inside a cache");
                        skipped_roots.insert(root.clone());
                        cache_skipped.push(root);
                        continue;
                    }
                } else {
                    tool_seen += 1;
                    if tool_seen > MAX_COPY_ENTRIES || tool_bytes > row_limit {
                        failed(&fresh);
                        return Err(ROW_TOO_LARGE);
                    }
                }
                let from = entry.path();
                let Some(leaf) = from.file_name() else {
                    continue;
                };
                let to = target.join(leaf);
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if covered(covers, &from) {
                    note(
                        leaf.to_string_lossy().into_owned(),
                        Some(from),
                        LEFT_RED_LIST,
                    );
                    continue;
                }
                // A cache root below a tool folder is admitted or skipped
                // whole, in table order, like the measure.
                if kind.is_dir()
                    && cache.is_none()
                    && let Some(root) = cache_roots.iter().find(|root| *root == &from)
                {
                    let left = cache_limit.saturating_sub(cache_bytes);
                    if cache_root_total(&from, folders, covers, data, home, left) > left {
                        skipped_roots.insert((*root).clone());
                        cache_skipped.push((*root).clone());
                    } else {
                        if std::fs::create_dir_all(&to).is_err() {
                            failed(&fresh);
                            return Err(ROW_NOT_CHECKED);
                        }
                        stack.push((from, to, Some((*root).clone())));
                    }
                    continue;
                }
                if kind.is_symlink() {
                    let Ok(real) = from.canonicalize() else {
                        note(
                            leaf.to_string_lossy().into_owned(),
                            Some(from),
                            LEFT_NOT_ADMITTED,
                        );
                        continue;
                    };
                    if roots.iter().any(|root| real.starts_with(root)) {
                        if covered(covers, &real) {
                            note(
                                leaf.to_string_lossy().into_owned(),
                                Some(from),
                                LEFT_RED_LIST,
                            );
                            continue;
                        }
                        if !real.is_file() && !real.is_dir() {
                            // A link to a socket or anything else no copy
                            // holds would dangle: leave it out and name it.
                            note(
                                leaf.to_string_lossy().into_owned(),
                                Some(from),
                                LEFT_NOT_ADMITTED,
                            );
                            continue;
                        }
                        // Inside the copied tree: made relative, so the
                        // copy stands alone. The target arrives with the
                        // walk, or the link dangles when it is refused.
                        let Some(relative) = relative_link(&to, &real, &roots, &fresh, home) else {
                            note(
                                leaf.to_string_lossy().into_owned(),
                                Some(from),
                                LEFT_NOT_ADMITTED,
                            );
                            continue;
                        };
                        if std::os::unix::fs::symlink(&relative, &to).is_err() {
                            failed(&fresh);
                            return Err(ROW_NOT_CHECKED);
                        }
                    } else if real.is_file()
                        && is_executable(&real)
                        && super::bwrap_launch::system_shows(&real)
                    {
                        // A link to a program the sandbox sees at the same
                        // path stays a link, absolute: a venv's python, a
                        // pipx or uv shim. No bytes, in either budget.
                        if std::os::unix::fs::symlink(&real, &to).is_err() {
                            failed(&fresh);
                            return Err(ROW_NOT_CHECKED);
                        }
                    } else if real.is_file() && is_executable(&real) {
                        // A link that leads out becomes a copied file when
                        // its target is an admitted program.
                        if !real.starts_with(home) {
                            note(
                                leaf.to_string_lossy().into_owned(),
                                Some(from),
                                LEFT_NOT_ADMITTED,
                            );
                            continue;
                        }
                        if covered(covers, &real) || !may_come_in(home, &real, data) {
                            note(
                                leaf.to_string_lossy().into_owned(),
                                Some(from),
                                LEFT_RED_LIST,
                            );
                            continue;
                        }
                        // Only what fits: the size first, no byte when it
                        // would pass the limit. Tools that overflow refuse
                        // the row; a cache that overflows is skipped and
                        // named instead — only a concurrent growth gets
                        // here, past the root's measured total.
                        if let Some(root) = &cache {
                            if real.metadata().is_ok_and(|info| {
                                cache_bytes.saturating_add(info.len()) > cache_limit
                            }) {
                                skipped_roots.insert(root.clone());
                                cache_skipped.push(root.clone());
                                continue;
                            }
                            match copy_bytes(&real, &to) {
                                Ok(size) => {
                                    cache_bytes += size;
                                    if cache_bytes > cache_limit {
                                        skipped_roots.insert(root.clone());
                                        cache_skipped.push(root.clone());
                                    }
                                }
                                Err(_) => {
                                    failed(&fresh);
                                    return Err(ROW_NOT_CHECKED);
                                }
                            }
                        } else {
                            if real
                                .metadata()
                                .is_ok_and(|info| tool_bytes.saturating_add(info.len()) > row_limit)
                            {
                                failed(&fresh);
                                return Err(ROW_TOO_LARGE);
                            }
                            match copy_bytes(&real, &to) {
                                Ok(size) => {
                                    tool_bytes += size;
                                    if tool_bytes > row_limit {
                                        failed(&fresh);
                                        return Err(ROW_TOO_LARGE);
                                    }
                                }
                                Err(_) => {
                                    failed(&fresh);
                                    return Err(ROW_NOT_CHECKED);
                                }
                            }
                        }
                    } else {
                        // Out to a folder, a non-program, or nowhere worth
                        // copying: left out and named, as a dangling link
                        // before it. In the home but refused (or in the data
                        // folder) it is red-listed; anywhere else, not
                        // admitted.
                        let refused = real.starts_with(home)
                            && (real.starts_with(data)
                                || covered(covers, &real)
                                || !may_come_in(home, &real, data));
                        note(
                            leaf.to_string_lossy().into_owned(),
                            Some(from),
                            if refused {
                                LEFT_RED_LIST
                            } else {
                                LEFT_NOT_ADMITTED
                            },
                        );
                    }
                    continue;
                }
                if kind.is_dir() {
                    if covered(covers, &from) {
                        note(
                            leaf.to_string_lossy().into_owned(),
                            Some(from),
                            LEFT_RED_LIST,
                        );
                        continue;
                    }
                    if std::fs::create_dir_all(&to).is_err() {
                        failed(&fresh);
                        return Err(ROW_NOT_CHECKED);
                    }
                    stack.push((from, to, cache.clone()));
                    continue;
                }
                if !kind.is_file() {
                    // Never sockets, pipes, devices.
                    skipped_special += 1;
                    continue;
                }
                // Every file by its real path after links.
                let Ok(real) = from.canonicalize() else {
                    note(
                        leaf.to_string_lossy().into_owned(),
                        Some(from),
                        LEFT_NOT_ADMITTED,
                    );
                    continue;
                };
                if !real.starts_with(home) || real.starts_with(data) || covered(covers, &real) {
                    note(
                        leaf.to_string_lossy().into_owned(),
                        Some(from),
                        if real.starts_with(home) && !real.starts_with(data) {
                            LEFT_RED_LIST
                        } else {
                            LEFT_NOT_ADMITTED
                        },
                    );
                    continue;
                }
                // Only what fits: the size first, no byte when it would
                // pass the limit. Tools that overflow refuse the row; a
                // cache that overflows is skipped and named instead.
                if let Some(root) = &cache {
                    if real
                        .metadata()
                        .is_ok_and(|info| cache_bytes.saturating_add(info.len()) > cache_limit)
                    {
                        skipped_roots.insert(root.clone());
                        cache_skipped.push(root.clone());
                        continue;
                    }
                    match copy_bytes(&real, &to) {
                        Ok(size) => {
                            cache_bytes += size;
                            if cache_bytes > cache_limit {
                                skipped_roots.insert(root.clone());
                                cache_skipped.push(root.clone());
                            }
                        }
                        Err(_) => {
                            failed(&fresh);
                            return Err(ROW_NOT_CHECKED);
                        }
                    }
                } else {
                    if real
                        .metadata()
                        .is_ok_and(|info| tool_bytes.saturating_add(info.len()) > row_limit)
                    {
                        failed(&fresh);
                        return Err(ROW_TOO_LARGE);
                    }
                    match copy_bytes(&real, &to) {
                        Ok(size) => {
                            tool_bytes += size;
                            if tool_bytes > row_limit {
                                failed(&fresh);
                                return Err(ROW_TOO_LARGE);
                            }
                        }
                        Err(_) => {
                            failed(&fresh);
                            return Err(ROW_NOT_CHECKED);
                        }
                    }
                }
            }
        }
    }
    let record = CopyRecord {
        fingerprint: fingerprint.to_owned(),
        bytes: tool_bytes.saturating_add(cache_bytes),
        entries: tool_seen.saturating_add(cache_seen),
        skipped_special,
        skipped_caches: skipped_cache_names(home, &cache_skipped),
        left_out: left_out
            .iter()
            .map(|left| RecordedLeftOut {
                name: left.name.clone(),
                path: left.path.clone(),
                reason: left.reason.to_owned(),
            })
            .collect(),
    };
    let Ok(record) = serde_json::to_vec(&record) else {
        failed(&fresh);
        return Err(ROW_NOT_CHECKED);
    };
    // The record stands beside the copy, never inside what the sandbox
    // mounts: written aside and renamed over, so a crash never leaves a
    // torn record. Before the switch, so no reader sees a copy without one.
    static TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let unique = TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = row_dir.join(format!(
        ".copy-{fingerprint}-{}-{unique}.tmp",
        std::process::id()
    ));
    if std::fs::write(&tmp, record).is_err() {
        failed(&fresh);
        return Err(ROW_NOT_CHECKED);
    }
    if std::fs::rename(&tmp, record_path(&row_dir, fingerprint)).is_err() {
        let _ = std::fs::remove_file(&tmp);
        failed(&fresh);
        return Err(ROW_NOT_CHECKED);
    }
    // Read-only afterwards: files keep their executable bits, never their
    // write or set-uid bits; folders lose write too, so the judged copy
    // cannot grow unjudged files.
    let mut stack = vec![fresh.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            failed(&fresh);
            return Err(ROW_NOT_CHECKED);
        };
        for entry in entries.flatten() {
            use std::os::unix::fs::PermissionsExt;
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                stack.push(path.clone());
            }
            let executable = kind.is_dir() || is_executable(&path);
            let mode = if executable { 0o555 } else { 0o444 };
            if std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).is_err() {
                failed(&fresh);
                return Err(ROW_NOT_CHECKED);
            }
        }
    }
    Ok(FreshCopy {
        dir: fresh,
        bytes: tool_bytes.saturating_add(cache_bytes),
        tool_bytes,
        left_out,
        skipped_caches: skipped_cache_names(home, &cache_skipped),
    })
}

/// Skipped cache roots as home-relative names, sorted, for the copy record
/// and `doctor`: what is left out is told once.
#[cfg(target_os = "linux")]
fn skipped_cache_names(home: &Path, skipped: &[PathBuf]) -> Vec<String> {
    let mut names: Vec<String> = skipped
        .iter()
        .map(|path| {
            path.strip_prefix(home)
                .map(|relative| relative.display().to_string())
                .unwrap_or_else(|_| path.display().to_string())
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

/// The relative link to lay at `to` (in the fresh copy) for a source target
/// `real` below one of the row's `roots`: the same relative path below the
/// copy. `home` must be canonical.
#[cfg(target_os = "linux")]
fn relative_link(
    to: &Path,
    real: &Path,
    roots: &[PathBuf],
    fresh: &Path,
    home: &Path,
) -> Option<PathBuf> {
    let root = roots.iter().find(|root| real.starts_with(root))?;
    let relative = real.strip_prefix(root).ok()?;
    let folder = root.strip_prefix(home).ok()?;
    let copied = fresh.join(folder).join(relative);
    let parent = to.parent()?;
    pathdiff_relative(parent, &copied)
}

/// `target` relative to `base`, both absolute. Only `..` and normal parts.
#[cfg(target_os = "linux")]
fn pathdiff_relative(base: &Path, target: &Path) -> Option<PathBuf> {
    let mut base = base.components().peekable();
    let mut target = target.components().peekable();
    loop {
        match (base.peek(), target.peek()) {
            (Some(left), Some(right)) if left == right => {
                base.next();
                target.next();
            }
            _ => break,
        }
    }
    let mut relative = PathBuf::new();
    for _ in base {
        relative.push("..");
    }
    for part in target {
        relative.push(part);
    }
    Some(relative)
}

/// Copy one file: a clone where the file system can, `copy_file_range`
/// otherwise, a plain copy on files that know neither. Never hard links.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn copy_bytes(source: &Path, dest: &Path) -> std::io::Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::io::AsRawFd;
    if source.as_os_str().as_bytes().contains(&b'\0') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a file name cannot hold NUL",
        ));
    }
    use std::os::unix::fs::PermissionsExt;
    let from = std::fs::File::open(source)?;
    // The copy keeps whether the source runs; the read-only pass seals the
    // exact bits later. Never set-uid bits.
    let executable = from
        .metadata()
        .is_ok_and(|info| info.permissions().mode() & 0o111 != 0);
    let mode = std::fs::Permissions::from_mode(if executable { 0o700 } else { 0o600 });
    // SAFETY: only the two open files' descriptors cross into `ioctl` and
    // `copy_file_range`; both calls are synchronous and touch no Rust memory.
    let cloned = unsafe {
        std::fs::File::create(dest).is_ok_and(|to| {
            const FICLONE: libc::c_ulong = 0x4004_9409;
            libc::ioctl(to.as_raw_fd(), FICLONE, from.as_raw_fd()) == 0
        })
    };
    if cloned {
        let size = std::fs::metadata(dest).map(|info| info.len())?;
        std::fs::set_permissions(dest, mode)?;
        return Ok(size);
    }
    let from = std::fs::File::open(source)?;
    let to = std::fs::File::create(dest)?;
    let mut total = 0u64;
    loop {
        // SAFETY: as above; null offsets move both files' cursors forward.
        let done = unsafe {
            libc::copy_file_range(
                from.as_raw_fd(),
                std::ptr::null_mut(),
                to.as_raw_fd(),
                std::ptr::null_mut(),
                1 << 20,
                0,
            )
        };
        if done < 0 {
            if total > 0 {
                return Err(std::io::Error::last_os_error());
            }
            break;
        }
        if done == 0 {
            drop((from, to));
            std::fs::set_permissions(dest, mode)?;
            return Ok(total);
        }
        total += done as u64;
    }
    drop((from, to));
    let size = std::fs::copy(source, dest)?;
    std::fs::set_permissions(dest, mode)?;
    Ok(size)
}

/// The store-wide total with `fresh_bytes` switched in for this row: the
/// newest copy of every other row (this row's own newest steps down) plus
/// the fresh one. Sizes come from the copy records; records that cannot be
/// read count nothing.
#[cfg(target_os = "linux")]
fn store_total(row_dir: &Path, fresh_bytes: u64) -> u64 {
    let Some(store) = row_dir.parent() else {
        return fresh_bytes;
    };
    let mut total = fresh_bytes;
    let Ok(rows) = std::fs::read_dir(store) else {
        return fresh_bytes;
    };
    for row in rows.flatten() {
        if row.file_type().is_ok_and(|kind| !kind.is_dir()) || row.path() == *row_dir {
            continue;
        }
        total = total.saturating_add(newest_copy_bytes(&row.path()));
    }
    total
}

/// Whether switching this fresh copy in would overflow the store-wide limit.
#[cfg(target_os = "linux")]
fn store_overflow(row_dir: &Path, fresh_bytes: u64, store_limit: u64) -> bool {
    store_total(row_dir, fresh_bytes) > store_limit
}

/// The bytes of a row's newest complete copy, or zero.
#[cfg(target_os = "linux")]
fn newest_copy_bytes(row_dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(row_dir) else {
        return 0;
    };
    let mut newest: Option<(std::time::SystemTime, u64)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        // Copies are folders; remembered refusals beside them are files.
        if entry.file_type().is_ok_and(|kind| !kind.is_dir()) {
            continue;
        }
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_none_or(|name| name.starts_with('.'))
        {
            continue;
        }
        let bytes = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| std::fs::read(record_path(row_dir, name)).ok())
            .filter(|bytes| bytes.len() <= 1024 * 1024)
            .and_then(|bytes| serde_json::from_slice::<CopyRecord>(&bytes).ok())
            .map(|record| record.bytes)
            .unwrap_or(0);
        let modified = entry.metadata().and_then(|info| info.modified()).ok();
        match (modified, &newest) {
            (Some(time), Some((known, _))) if time <= *known => {}
            (Some(time), _) => newest = Some((time, bytes)),
            (None, None) => newest = Some((std::time::UNIX_EPOCH, bytes)),
            (None, Some(_)) => {}
        }
    }
    newest.map(|(_, bytes)| bytes).unwrap_or(0)
}

/// After the switch: the row keeps its current copy and the newest older one
/// (a launch that resolved the old path a breath ago still starts); older
/// copies go — never one a sandbox still uses, whatever the limits say.
/// Removal re-adds the write bit first: copies are read-only.
#[cfg(target_os = "linux")]
fn prune_row(row_dir: &Path, fingerprint: &str) {
    let Ok(entries) = std::fs::read_dir(row_dir) else {
        return;
    };
    let mut copies: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if name.starts_with('.') || name == fingerprint {
            continue;
        }
        // A remembered refusal is useless now that the row fits again: the
        // copy proves it. The write path clears older ones the same way.
        if name.ends_with(REFUSED_SUFFIX) {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            // A record whose copy is gone is a leftover of a crash; only
            // old ones go, never a live build's. A lock file is never
            // unlinked, whatever its age: a waiter may already hold it
            // open, and its lock must stay on a live inode.
            if let Some(stem) = name.strip_suffix(COPY_SUFFIX)
                && !row_dir.join(stem).exists()
                && entry.metadata().is_ok_and(|info| {
                    info.modified().is_ok_and(|time| {
                        time.elapsed()
                            .is_ok_and(|age| age > std::time::Duration::from_secs(3600))
                    })
                })
            {
                let _ = std::fs::remove_file(&path);
            }
            continue;
        }
        // A fingerprint folder without its record never completed: it goes.
        if read_copy_record(row_dir, name).is_none() {
            remove_old_copy(&path);
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|info| info.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        copies.push((modified, path));
    }
    copies.sort_by_key(|copy| std::cmp::Reverse(copy.0));
    for (_, path) in copies.into_iter().skip(1) {
        remove_old_copy(&path);
    }
}

/// Over the store-wide limit, the oldest copies go first — never a row's
/// newest, which a launch may be resolving right now.
#[cfg(target_os = "linux")]
fn prune_store(store: &Path) {
    let total = |rows: &[PathBuf]| {
        rows.iter()
            .map(|row| newest_copy_bytes(row))
            .fold(0u64, u64::saturating_add)
    };
    let Ok(entries) = std::fs::read_dir(store) else {
        return;
    };
    let rows: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    let store_limit = max_store_bytes();
    if total(&rows) <= store_limit {
        // Still drop every row's third-oldest and older: only the newest
        // two copies of a row ever stay.
        for row in &rows {
            trim_row_copies(row);
        }
        return;
    }
    let mut copies: Vec<(std::time::SystemTime, PathBuf, PathBuf)> = Vec::new();
    for row in &rows {
        let Ok(entries) = std::fs::read_dir(row) else {
            continue;
        };
        let mut ours: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_none_or(|name| name.starts_with('.'))
                || !path.is_dir()
            {
                continue;
            }
            let modified = entry
                .metadata()
                .and_then(|info| info.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            ours.push((modified, path));
        }
        ours.sort_by_key(|copy| std::cmp::Reverse(copy.0));
        for (modified, path) in ours.into_iter().skip(1) {
            copies.push((modified, row.clone(), path));
        }
    }
    copies.sort_by_key(|copy| copy.0);
    for (_, _, path) in copies {
        if total(&rows) <= store_limit {
            break;
        }
        remove_old_copy(&path);
    }
    for row in &rows {
        trim_row_copies(row);
    }
}

/// Keep a row's newest two copies; older ones go.
#[cfg(target_os = "linux")]
fn trim_row_copies(row_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(row_dir) else {
        return;
    };
    let mut copies: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_none_or(|name| name.starts_with('.'))
            || !path.is_dir()
        {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|info| info.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        copies.push((modified, path));
    }
    copies.sort_by_key(|copy| std::cmp::Reverse(copy.0));
    for (_, path) in copies.into_iter().skip(2) {
        remove_old_copy(&path);
    }
}

/// Remove one old copy — never one a sandbox still uses: the exclusive
/// lock without waiting decides, and a held (or unopenable) lock means the
/// copy stays, at any limit. The lock is held for the whole removal, then
/// the record beside it goes with the copy. The lock file itself is never
/// unlinked: it is empty, and unlinking it would orphan the lock of a
/// waiter that already holds it open. Best effort: copies are read-only, so
/// the write bit goes back first.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn remove_old_copy(dir: &Path) {
    use std::os::unix::io::AsRawFd;
    let (Some(row_dir), Some(name)) =
        (dir.parent(), dir.file_name().and_then(|name| name.to_str()))
    else {
        return;
    };
    let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(row_dir.join(format!("{name}{LOCK_SUFFIX}")))
    else {
        return;
    };
    // SAFETY: flock on a descriptor this function owns; synchronous, touches
    // no Rust memory.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return;
    }
    remove_copy_tree(dir);
    let _ = std::fs::remove_file(record_path(row_dir, name));
}

/// Remove a tree that may hold read-only judged copies: every folder gets
/// its write bit back first, then the tree goes. Best effort.
#[cfg(target_os = "linux")]
pub fn remove_copy_tree(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(path) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&path) else {
            continue;
        };
        for entry in entries.flatten() {
            let child = entry.path();
            if entry
                .file_type()
                .is_ok_and(|kind| kind.is_dir() && !kind.is_symlink())
            {
                let _ = std::fs::set_permissions(&child, std::fs::Permissions::from_mode(0o700));
                stack.push(child);
            }
        }
    }
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    let _ = std::fs::remove_dir_all(dir);
}

/// The bin entries of one brought copy: the programs found in it, by name,
/// pointing at their guest places. `folders` are the row's home folders the
/// copy mirrors, in order. A kept link to a system program points at the
/// same absolute path; everything else resolves inside the copy.
#[cfg(target_os = "linux")]
fn copy_entries(row: &str, dir: &Path, folders: &[PathBuf], home: &Path) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    for folder in folders {
        let Ok(relative) = folder.strip_prefix(home) else {
            continue;
        };
        let root = dir.join(relative);
        for (name, host) in row_programs(&root) {
            let resolved = host.canonicalize().unwrap_or(host.clone());
            if let Ok(relative) = resolved.strip_prefix(dir) {
                entries.push((name, format!("{GUEST_TOOLS}/{row}/{}", relative.display())));
            } else if super::bwrap_launch::system_shows(&resolved) {
                // A kept link to a system program: the same absolute path.
                entries.push((name, resolved.display().to_string()));
            }
        }
    }
    entries.sort();
    entries.dedup();
    entries
}

/// The real path of `path` and the kind of what stands there, both from one
/// descriptor: the kernel names what it holds, so a link swapped between the
/// listing and the judgment is judged as it is now. The descriptor only names
/// the thing (`O_PATH`): nothing is opened, so no pipe or device can wait. Off
/// Linux the canonical path is the answer.
fn pinned(path: &Path) -> Option<(PathBuf, std::fs::FileType)> {
    let canonical = path.canonicalize().ok()?;
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::{fs::OpenOptionsExt, io::AsRawFd};
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
            .open(&canonical)
            .ok()?;
        let kind = file.metadata().ok()?.file_type();
        let real = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()?;
        Some((real, kind))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let kind = canonical.metadata().ok()?.file_type();
        Some((canonical, kind))
    }
}

/// At most this many bytes read from the kernel's socket list: the table is
/// small, and a runaway read must not stall a start.
#[cfg(target_os = "linux")]
const MAX_UNIX_TABLE_BYTES: usize = 16 * 1024 * 1024;
/// At most this many processes scanned while resolving relative socket names
/// to the working folders of the processes that hold them.
#[cfg(target_os = "linux")]
const MAX_SOCKET_HOLDER_PIDS: usize = 65_536;
/// At most this many file descriptors scanned in that search.
#[cfg(target_os = "linux")]
const MAX_SOCKET_HOLDER_FDS: usize = 1_000_000;

/// The bound filesystem sockets of this computer now, for the project's own
/// folder, which the agent writes: only a socket that answers is covered there.
/// Everything else a sandbox has is searched for sockets, pipes and devices
/// with the red list. Absolute names as bound; relative names made whole with
/// the working folder of a process that holds them; abstract and unnamed
/// sockets have no path. An unreadable table is an error: no list, no cover.
#[cfg(target_os = "linux")]
pub(crate) fn bound_sockets() -> std::io::Result<Vec<PathBuf>> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::FileTypeExt;
    let table = std::fs::read("/proc/net/unix")?;
    if table.len() > MAX_UNIX_TABLE_BYTES || !table.starts_with(b"Num") {
        return Err(std::io::Error::other("unknown /proc/net/unix format"));
    }
    let mut absolute: Vec<Vec<u8>> = Vec::new();
    let mut relative: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut at_names: Vec<(u64, Vec<u8>)> = Vec::new();
    for (inode, name) in unix_table_names(&table) {
        let name = name.as_slice();
        if name.is_empty() {
            // Unnamed: no filesystem path, nothing to cover.
            continue;
        }
        if name.starts_with(b"/") {
            absolute.push(name.to_vec());
        } else if name.starts_with(b"@") {
            // Abstract, or a relative filesystem name starting with `@`:
            // told apart below, by whether a holder's working folder holds
            // it as a socket file.
            at_names.push((inode, name.to_vec()));
        } else {
            relative.push((inode, name.to_vec()));
        }
    }
    let mut paths: Vec<PathBuf> = absolute.into_iter().map(socket_path_bytes).collect();
    if !relative.is_empty() || !at_names.is_empty() {
        let holders = socket_holders();
        for (inode, name) in &relative {
            if let Some(pids) = holders.get(inode) {
                for pid in pids {
                    // Every holder's working folder: the binder's names the
                    // socket, the rest name phantoms whose covers are
                    // skipped at launch. Gone or unreadable is no error.
                    if let Ok(cwd) = std::fs::read_link(format!("/proc/{pid}/cwd")) {
                        paths.push(socket_path(cwd.join(std::ffi::OsStr::from_bytes(name))));
                    }
                }
            }
        }
        for (inode, name) in &at_names {
            // Abstract sockets have no file and stay skipped, silently:
            // they are ubiquitous. A relative filesystem socket whose name
            // starts with `@` is covered when a holder's working folder
            // holds it as a socket file — and only then, so a mere file of
            // that name is never covered.
            if let Some(pids) = holders.get(inode) {
                for pid in pids {
                    if let Ok(cwd) = std::fs::read_link(format!("/proc/{pid}/cwd")) {
                        let path = cwd.join(std::ffi::OsStr::from_bytes(name));
                        if std::fs::symlink_metadata(&path)
                            .is_ok_and(|info| info.file_type().is_socket())
                        {
                            paths.push(socket_path(path));
                        }
                    }
                }
            }
        }
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// The rows of the kernel's unix socket list, as inode and name. The kernel
/// prints a bound name's bytes as they are, so a newline in a name goes on
/// as a line of its own: a line that is no row continues the name before
/// it, newline included.
#[cfg(target_os = "linux")]
fn unix_table_names(table: &[u8]) -> Vec<(u64, Vec<u8>)> {
    let mut rows: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut lines: Vec<&[u8]> = table.split(|byte| *byte == b'\n').skip(1).collect();
    // The table ends with a newline: the empty piece after it is no line.
    if lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    for line in lines {
        match unix_table_entry(line) {
            Some((inode, name)) => rows.push((inode, name.to_vec())),
            None => {
                if let Some((_, name)) = rows.last_mut().filter(|(_, name)| !name.is_empty()) {
                    name.push(b'\n');
                    name.extend_from_slice(line);
                }
            }
        }
    }
    rows
}

/// One row of the kernel's unix socket list: the socket's inode and its bound
/// name as raw bytes, taken as the bytes they have. Every bound socket
/// counts, listening or not: a datagram socket answers too. None when the
/// line cannot be read. The name starts after exactly one blank past the
/// inode, so a name with a leading blank keeps it.
#[cfg(target_os = "linux")]
fn unix_table_entry(line: &[u8]) -> Option<(u64, &[u8])> {
    let blank = |byte: &u8| *byte == b' ' || *byte == b'\t';
    let mut rest = line;
    let mut inode = None;
    for field in 0..7 {
        let start = rest.iter().position(|byte| !blank(byte))?;
        rest = &rest[start..];
        let end = rest.iter().position(blank).unwrap_or(rest.len());
        if field == 6 {
            inode = Some(
                std::str::from_utf8(&rest[..end])
                    .ok()?
                    .parse::<u64>()
                    .ok()?,
            );
        }
        rest = &rest[end..];
    }
    if rest.first().is_some_and(blank) {
        rest = &rest[1..];
    }
    Some((inode?, rest))
}

/// Which processes hold which sockets: inode to holder pids, from
/// `/proc/<pid>/fd`, with how many processes could not be read (another
/// user's, or gone mid-scan). Bounded: past the limits the scan stops, and
/// what is missed is counted as unresolved by the caller.
#[cfg(target_os = "linux")]
fn socket_holders() -> HashMap<u64, Vec<u32>> {
    let mut holders: HashMap<u64, Vec<u32>> = HashMap::new();
    let mut seen = 0usize;
    let Ok(procs) = std::fs::read_dir("/proc") else {
        return holders;
    };
    for entry in procs.flatten().take(MAX_SOCKET_HOLDER_PIDS) {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            seen += 1;
            if seen > MAX_SOCKET_HOLDER_FDS {
                return holders;
            }
            // A descriptor's target: `socket:[inode]`, a pipe, a file. Gone
            // mid-scan is no error.
            let Ok(target) = std::fs::read_link(fd.path()) else {
                continue;
            };
            let Some(text) = target.to_str() else {
                continue;
            };
            let Some(inode) = text
                .strip_prefix("socket:[")
                .and_then(|rest| rest.strip_suffix(']'))
                .and_then(|digits| digits.parse::<u64>().ok())
            else {
                continue;
            };
            holders.entry(inode).or_default().push(pid);
        }
    }
    for pids in holders.values_mut() {
        pids.sort();
        pids.dedup();
    }
    holders
}

/// A listed socket path, settled: links resolved when they can be, else the
/// bytes as listed. Never refuses: a stale name covers nothing and its cover
/// is skipped at launch; an unreadable one stays covered.
#[cfg(target_os = "linux")]
fn socket_path(path: PathBuf) -> PathBuf {
    std::fs::canonicalize(&path).unwrap_or(path)
}

/// A listed absolute socket path, from its raw bytes.
#[cfg(target_os = "linux")]
fn socket_path_bytes(name: Vec<u8>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    socket_path(PathBuf::from(std::ffi::OsString::from_vec(name)))
}

/// One opening as a launch has it: judged now, through the one door.
struct Opened {
    /// Its place in the list of openings.
    index: usize,
    shown: ShownEntry,
}

/// The one pass over the openings, for `/host` and for the tools alike: what
/// stands in a launch, and what stays out. A link swapped after the opening, or
/// a red list that grew, keeps a path out. Folders inside a standing opening
/// that could not be listed are covered whole and named with it.
fn judged_openings(
    opened: &[PathBuf],
    homes: &[PathBuf],
    data_dir: &Path,
) -> (Vec<Opened>, Vec<OpeningRefusal>) {
    let (mut standing, mut refused) = (Vec::new(), Vec::new());
    let mut hidden = 0;
    let mut seen: HashSet<&PathBuf> = HashSet::new();
    for (index, path) in opened
        .iter()
        .enumerate()
        .filter(|(_, path)| seen.insert(path))
    {
        let path = path.clone();
        match ShownEntry::judge(path.clone(), homes, data_dir) {
            Ok(shown) if hidden + shown.covers().len() > MAX_HIDDEN => {
                refused.push(OpeningRefusal {
                    path,
                    closed: Closed {
                        reason: OPEN_TOO_MANY,
                        count: shown.covers().len(),
                    },
                })
            }
            Ok(shown) => {
                hidden += shown.covers().len();
                for sub in shown.unsearched() {
                    refused.push(OpeningRefusal {
                        path: sub.clone(),
                        closed: OPEN_UNSEARCHED.into(),
                    });
                }
                standing.push(Opened { index, shown });
            }
            Err(closed) => refused.push(OpeningRefusal { path, closed }),
        }
    }
    (standing, refused)
}

/// The openings of `opened` that a launch now would leave out, with the
/// folders inside the standing ones that could not be listed (covered whole).
pub fn refused_openings(home: &Path, opened: &[PathBuf], data_dir: &Path) -> Vec<OpeningRefusal> {
    if opened.is_empty() {
        return Vec::new();
    }
    judged_openings(opened, &known_homes(home), data_dir).1
}

/// The project roots of a launch that the judge keeps out of the view: the
/// repository, reference roots, data mounts and git folders are judged like
/// openings, and what stays out is told instead of dropped silently.
pub fn refused_project_roots(
    homes: &[PathBuf],
    roots: &[String],
    data_dir: &Path,
) -> Vec<OpeningRefusal> {
    let mut refused = Vec::new();
    let data_dir = data_dir
        .canonicalize()
        .unwrap_or_else(|_| data_dir.to_path_buf());
    for root in roots {
        let Ok(path) = Path::new(root).canonicalize() else {
            refused.push(OpeningRefusal {
                path: PathBuf::from(root),
                closed: OPEN_MOVED.into(),
            });
            continue;
        };
        // Below wefton's data folder the judge always refuses, and the
        // launch brings the workspace another way (`/work`): naming it
        // "left out" would tell the leader its own work is missing.
        if path != data_dir && path.starts_with(&data_dir) {
            continue;
        }
        match ShownEntry::judge_scoped(path.clone(), homes, &data_dir, std::slice::from_ref(&path))
        {
            Ok(entry) => {
                // Folders inside a standing root that could not be listed
                // are covered whole; like inside an opening, they are told.
                for sub in entry.unsearched() {
                    if !refused.iter().any(|refused| refused.path == *sub) {
                        refused.push(OpeningRefusal {
                            path: sub.clone(),
                            closed: OPEN_UNSEARCHED.into(),
                        });
                    }
                }
            }
            Err(closed) => refused.push(OpeningRefusal { path, closed }),
        }
    }
    refused
}

/// Opened folders: entries like rows. In a turn they stand under `/host`,
/// mounted and covered by the launch; a tool folder at its own path and every
/// opening of a check (at [`GUEST_OPENED`]) are mounted and covered here.
fn plan_opened(
    home: &Path,
    opened: &[PathBuf],
    mode: PlanMode,
    data_dir: &Path,
    plan: &mut ToolPlan,
) {
    let homes = if opened.is_empty() {
        Vec::new()
    } else {
        known_homes(home)
    };
    let (standing, refused) = judged_openings(opened, &homes, data_dir);
    for refused in refused {
        if !plan.skipped.contains(&refused.path) {
            plan.skipped.push(refused.path.clone());
        }
        plan.opening_refusals.push(refused);
    }
    let places: Vec<PathBuf> = standing
        .iter()
        .map(|one| one.shown.path().to_path_buf())
        .collect();
    for Opened { index, shown } in standing {
        let host = shown.path().to_path_buf();
        let masks = shown.covers();
        // Folders the search could not list are covered whole above; the
        // launch record names them to the leader with the refusals.
        for sub in shown.unsearched() {
            if !plan.skipped.contains(sub) {
                plan.skipped.push(sub.clone());
            }
        }
        let own_place = mode == PlanMode::Turn && has_own_place(&host);
        // An opening around this one brings it along, covers included.
        let inside = places
            .iter()
            .any(|place| *place != host && has_own_place(place) && host.starts_with(place));
        let guest = match mode {
            PlanMode::Turn if own_place => host.display().to_string(),
            PlanMode::Turn => format!("/host{}", host.display()),
            PlanMode::Check => format!("{GUEST_OPENED}/{index}"),
        };
        if mode == PlanMode::Check || (own_place && !inside) {
            plan.mounts.push(ToolMount {
                host: host.clone(),
                guest: guest.clone(),
            });
            for (path, directory) in masks {
                if let Ok(relative) = path.strip_prefix(&host) {
                    plan.masks.push(ToolMask {
                        host: path.clone(),
                        guest: format!("{guest}/{}", relative.display()),
                        directory: *directory,
                    });
                }
            }
        }
        for (name, program) in row_programs(&host) {
            if covered(masks, &program) {
                note_left_out(plan, name, Some(program), LEFT_RED_LIST);
                continue;
            }
            let resolved = program.canonicalize().unwrap_or_else(|_| program.clone());
            if covered(masks, &resolved) {
                note_left_out(plan, name, Some(program), LEFT_RED_LIST);
            } else if let Ok(relative) = resolved.strip_prefix(&host) {
                note_entry(plan, name, format!("{guest}/{}", relative.display()));
            } else if !shown_by_system(&resolved) {
                let kept_out = !may_come_in(home, &resolved, data_dir);
                let why = [LEFT_NOT_ADMITTED, LEFT_RED_LIST][usize::from(kept_out)];
                note_left_out(plan, name, Some(program), why);
            }
        }
    }
}

/// A program of the system folders is there without an entry.
fn shown_by_system(path: &Path) -> bool {
    #[cfg(target_os = "linux")]
    return super::bwrap_launch::system_shows(path);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        false
    }
}

/// Every installed row, brought in or why not, in table order. Rows that are
/// not installed are not spoken of.
fn plan_rows(
    home: &Path,
    projects: &[PathBuf],
    check_words: &[&str],
    rows: &[&'static ToolRow],
    brought: &HashMap<&str, (PathBuf, Vec<String>)>,
    refused: &HashMap<&str, (&'static str, Option<TooLarge>)>,
    plan: &mut ToolPlan,
) {
    for row in TOOL_ROWS {
        if row.id == "rust" {
            let used = rust_used(projects, check_words);
            #[cfg(target_os = "linux")]
            let installed = super::linux_rust_toolchain::RustToolchain::installed().is_some();
            #[cfg(not(target_os = "linux"))]
            let installed = false;
            if !installed {
                continue;
            }
            plan.rows.push(RowStatus {
                id: row.id,
                used_by_project: used,
                reason: if used { ROW_PROJECTED } else { ROW_NOT_USED },
                too_large: None,
                skipped_caches: Vec::new(),
            });
            continue;
        }
        let installed = if row.id == "localbin" {
            home.join("bin").is_dir() || home.join(".local/bin").is_dir()
        } else {
            row.folders.iter().any(|folder| home.join(folder).is_dir())
        };
        if !installed {
            continue;
        }
        let used = rows.iter().any(|used| used.id == row.id);
        if !used {
            plan.rows.push(RowStatus {
                id: row.id,
                used_by_project: false,
                reason: ROW_NOT_USED,
                too_large: None,
                skipped_caches: Vec::new(),
            });
            continue;
        }
        let brought = brought.get(row.id);
        let (reason, too_large) = refused
            .get(row.id)
            .cloned()
            .unwrap_or((ROW_NOT_CHECKED, None));
        plan.rows.push(RowStatus {
            id: row.id,
            used_by_project: true,
            reason: if brought.is_some() {
                ROW_BROUGHT_IN
            } else {
                reason
            },
            too_large: if brought.is_some() { None } else { too_large },
            skipped_caches: brought
                .map(|(_, skipped)| skipped.clone())
                .unwrap_or_default(),
        });
    }
}

/// Whether a host or guest path may travel into a launch's arguments.
fn arg_path(path: &str) -> bool {
    !path.is_empty() && !path.contains(char::is_control)
}

/// Whether a cover may travel into a launch's arguments: a dropped cover
/// opens its socket to the sandbox, so only the empty path and NUL (which
/// no argument vector can spell) drop one. Control characters travel as the
/// bytes they are; a name that is not UTF-8 never reaches here — its opening
/// is refused instead.
fn mask_arg_path(path: &str) -> bool {
    !path.is_empty() && !path.contains('\0')
}

/// Whether a guest path is the opened place or below it.
fn under_opened(guest: &str) -> bool {
    guest
        .strip_prefix(GUEST_OPENED)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Whether a cover has nothing left to hide: its host path went away since it
/// was found, or this user, and so the sandbox, cannot reach it. A bind over
/// it inside a read-only mount would stop the start.
pub(crate) fn nothing_to_cover(host: &Path) -> bool {
    use std::io::ErrorKind::{NotADirectory, NotFound, PermissionDenied};
    std::fs::symlink_metadata(host)
        .is_err_and(|error| matches!(error.kind(), NotFound | NotADirectory | PermissionDenied))
}

/// Append a [`ToolPlan`] to launch arguments: the read-only row copies, the
/// private bin folder (fresh for this launch, entries pointing at the guest
/// places), and the covers inside a check's opened mounts — all read-only
/// when the launch runs. The same for a worker, a reviewer, a researcher, an
/// integrator and a check. Opened folders (checks only) mount below a fresh
/// tmpfs at the opened place: their per-opening mount points cannot be
/// pre-created on a read-only root.
pub fn append_plan(args: &mut Vec<String>, plan: &ToolPlan) {
    for mount in &plan.mounts {
        if !arg_path(&mount.guest) || under_opened(&mount.guest) {
            continue;
        }
        let Some(host) = mount.host.to_str().filter(|host| arg_path(host)) else {
            continue;
        };
        args.extend(["--ro-bind".to_owned(), host.to_owned(), mount.guest.clone()]);
    }
    let opened: Vec<&ToolMount> = plan
        .mounts
        .iter()
        .filter(|mount| arg_path(&mount.guest) && under_opened(&mount.guest))
        .collect();
    if !opened.is_empty() {
        args.extend(["--tmpfs".to_owned(), GUEST_OPENED.to_owned()]);
        for mount in &opened {
            if let Some(host) = mount.host.to_str().filter(|host| arg_path(host)) {
                args.extend(["--ro-bind".to_owned(), host.to_owned(), mount.guest.clone()]);
            }
        }
        args.extend(["--remount-ro".to_owned(), GUEST_OPENED.to_owned()]);
    }
    let entries: Vec<&ToolEntry> = plan
        .entries
        .iter()
        .filter(|entry| arg_path(&entry.target) && entry_name(entry.name.as_str()).is_some())
        .collect();
    if !entries.is_empty() {
        args.extend(["--tmpfs".to_owned(), GUEST_BIN.to_owned()]);
        for entry in &entries {
            args.extend([
                "--symlink".to_owned(),
                entry.target.clone(),
                format!("{GUEST_BIN}/{}", entry.name),
            ]);
        }
        args.extend(["--remount-ro".to_owned(), GUEST_BIN.to_owned()]);
    }
    let mut covered = Vec::new();
    for mask in &plan.masks {
        if !mask_arg_path(&mask.guest) {
            continue;
        }
        if nothing_to_cover(&mask.host) {
            continue;
        }
        if mask.directory {
            args.extend(["--tmpfs".to_owned(), mask.guest.clone()]);
            covered.push(mask.guest.clone());
        } else {
            args.extend([
                "--ro-bind".to_owned(),
                "/dev/null".to_owned(),
                mask.guest.clone(),
            ]);
        }
    }
    for guest in covered {
        args.extend(["--remount-ro".to_owned(), guest]);
    }
}

/// `PATH` with the private bin folder: after wefton's own commands, the
/// vendor's and the projected toolchain, before the system paths — a tool of
/// the home never hides one of wefton. Without a system segment the folder
/// goes last, where it hides nothing.
pub fn path_with_home_tools(base: &str) -> String {
    let mut parts: Vec<&str> = base.split(':').collect();
    let at = parts
        .iter()
        .position(|part| *part == "/usr/bin" || *part == "/bin")
        .unwrap_or(parts.len());
    parts.insert(at, GUEST_BIN);
    parts.join(":")
}

/// Every static guest folder below [`GUEST_TOOLS`], relative
/// (`opt/wefton/...`): what a check image creates so the mounts land on a
/// read-only root. One mount point per row: the row's copy stands below it.
pub fn guest_dir_names() -> Vec<String> {
    let mut dirs = vec![
        "opt/wefton/tools".to_owned(),
        "opt/wefton/tools/bin".to_owned(),
        "opt/wefton/tools/opened".to_owned(),
    ];
    for row in TOOL_ROWS {
        if row.id == "rust" {
            continue;
        }
        dirs.push(format!("opt/wefton/tools/{}", row.id));
    }
    dirs.sort();
    dirs.dedup();
    dirs
}

/// A command the project uses that the agent will not find in its sandbox.
pub struct MissingCommand {
    /// The command (first word) that is missing.
    pub command: String,
    /// The table row that would provide it, if any.
    pub row: Option<&'static str>,
    /// Where it exists on this host, if it does (a folder the leader can open).
    pub found: Option<PathBuf>,
    /// Why a left-out entry does not come in, if it was left out and named.
    pub left_out: Option<&'static str>,
    /// Why the command's row stays out, when the row is installed but refused
    /// or too large: one of [`ROW_RED_LISTED`], [`ROW_NOT_CHECKED`] or
    /// [`ROW_TOO_LARGE`]. Such a row says so, never "not installed".
    pub row_reason: Option<&'static str>,
    /// When the row reason is [`ROW_TOO_LARGE`]: which folder is too large,
    /// how large, and which limit it passes.
    pub too_large: Option<TooLarge>,
}

/// Commands of the project (its scripts' first words plus the given check
/// first words) that are not found on the `PATH` the sandbox really gets: a
/// system tool, Rust (when projected), or an entry of the private bin folder
/// the launch builds. What is used but unfound is always named, with where
/// it exists on the host, why a left-out entry does not come in, and why an
/// installed row stays out.
pub fn missing_commands(
    project: &Path,
    home: &Path,
    check_words: &[&str],
    opened: &[PathBuf],
    data_dir: &Path,
) -> Vec<MissingCommand> {
    let mut words = script_first_words(project);
    words.extend(check_words.iter().map(|word| word.to_string()));
    words.sort();
    words.dedup();
    words.retain(|word| {
        !word.is_empty()
            && !matches!(
                word.as_str(),
                "sh" | "echo" | "test" | "[" | "true" | "false" | "exit" | "exec" | "cd" | "export"
            )
    });
    // What the sandbox really gets: system tools, Rust when projected, and
    // the private bin entries of a turn's plan (check words name needs, not
    // what a turn mounts: a check-only tool reaches a turn through an opening).
    let projects = [project.to_path_buf()];
    let turn = plan(home, &projects, &[], opened, PlanMode::Turn, data_dir);
    let provided: std::collections::BTreeSet<&str> = turn
        .entries
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    // System tools count after links: `/usr/bin/python3` is a link (often
    // through `/etc/alternatives`), and it is present, not missing.
    let system = |word: &str| {
        ["/usr/bin", "/bin"]
            .iter()
            .any(|dir| is_executable(&Path::new(dir).join(word)))
    };
    #[cfg(target_os = "linux")]
    let rust_projected = project.join("Cargo.toml").is_file()
        && crate::linux_rust_toolchain::RustToolchain::installed().is_some();
    #[cfg(not(target_os = "linux"))]
    let rust_projected = false;
    let row_of = |word: &str| {
        TOOL_ROWS
            .iter()
            .filter(|row| row.id != "rust")
            .find(|row| row.commands.contains(&word))
            .map(|row| row.id)
    };
    let Ok(home) = home.canonicalize() else {
        return Vec::new();
    };
    let mut missing: Vec<MissingCommand> = words
        .into_iter()
        .filter(|word| {
            !(system(word)
                || provided.contains(word.as_str())
                || (rust_projected && matches!(word.as_str(), "cargo" | "rustc")))
        })
        .filter_map(|command| {
            let row = row_of(&command);
            // A word that is neither a table command nor an executable on the
            // host is a package runner (jest, pytest), a typo or a
            // placeholder: not a home tool, and naming it would echo script
            // contents into output. Only table commands and host executables
            // are named. Rust keeps its own wording, never this list.
            let found = find_in_home(&home, &command, data_dir).or_else(|| tool_root_of(&command));
            if row.is_none()
                && found.is_none()
                && !turn.left_out.iter().any(|left| left.name == command)
            {
                return None;
            }
            let left_out = turn
                .left_out
                .iter()
                .find(|left| left.name == command)
                .map(|left| left.reason);
            // An installed row that stays out says why, never "not
            // installed": the copy refused it, could not check it, or found
            // it too large.
            let status = row.and_then(|id| turn.rows.iter().find(|status| status.id == id));
            let row_reason = status.and_then(|status| match status.reason {
                ROW_RED_LISTED | ROW_NOT_CHECKED | ROW_TOO_LARGE => Some(status.reason),
                _ => None,
            });
            let too_large = status.and_then(|status| {
                (status.reason == ROW_TOO_LARGE)
                    .then(|| status.too_large.clone())
                    .flatten()
            });
            Some(MissingCommand {
                command,
                row,
                found,
                left_out,
                row_reason,
                too_large,
            })
        })
        .collect();
    missing.sort_by(|left, right| left.command.cmp(&right.command));
    missing
}

/// Where an executable named `name` lives in the home, if it does: the
/// smallest folder among the table's folders, the bin folders and `~/tools`
/// that holds it, else the shallowest folder a bounded sweep of the home
/// finds it in. Only admitted files are named, so the leader is never told
/// to open a refused path. Links are not followed; deleted files are not tools.
fn find_in_home(home: &Path, name: &str, data_dir: &Path) -> Option<PathBuf> {
    if name.is_empty() || name.contains('/') || name.contains(char::is_control) {
        return None;
    }
    let mut candidates = Vec::new();
    for row in TOOL_ROWS {
        for folder in row.folders {
            candidates.push(home.join(folder));
        }
    }
    candidates.push(home.join("tools"));
    candidates.push(home.join(".local/bin"));
    candidates.push(home.join("bin"));
    for root in candidates {
        if let Some(found) = find_admitted(&root, name, 0, 5, home, data_dir) {
            return Some(found);
        }
    }
    // A host executable installed outside the table (a `zig` under `~/opt`,
    // a ghcup or elan toolchain): a bounded sweep of the home's top level.
    let Ok(top) = std::fs::read_dir(home) else {
        return None;
    };
    for entry in top.flatten().take(128) {
        if entry.file_type().is_ok_and(|kind| kind.is_dir())
            && let Some(found) = find_admitted(&entry.path(), name, 0, 2, home, data_dir)
        {
            return Some(found);
        }
    }
    None
}

fn find_admitted(
    dir: &Path,
    name: &str,
    depth: usize,
    max_depth: usize,
    home: &Path,
    data_dir: &Path,
) -> Option<PathBuf> {
    if depth > max_depth {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten().take(200) {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_file() && entry.file_name().to_str() == Some(name) {
            if path.components().any(|part| part.as_os_str() == "Trash") {
                continue;
            }
            if is_executable(&path) && may_come_in(home, &path, data_dir) {
                return path.parent().map(Path::to_path_buf);
            }
        } else if kind.is_dir()
            && depth < max_depth
            && let Some(found) = find_admitted(&path, name, depth + 1, max_depth, home, data_dir)
        {
            return Some(found);
        }
    }
    None
}

/// The note at the top of `/host`, kept in the data folder.
pub fn write_note(data_dir: &Path) -> Option<PathBuf> {
    let path = data_dir.join("home-note.txt");
    if std::fs::read_to_string(&path).is_ok_and(|text| text == NOTE) {
        return Some(path);
    }
    owner_only_write(&path, NOTE).ok()?;
    Some(path)
}

fn owner_only_write(path: &Path, text: &str) -> std::io::Result<()> {
    std::fs::write(path, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// The home folders of this host that a view hides.
pub fn hidden_homes(user_homes: &[String]) -> Vec<PathBuf> {
    let mut homes: Vec<PathBuf> = user_homes
        .iter()
        .filter_map(|home| Path::new(home).canonicalize().ok())
        .filter(|home| home.is_dir() && home.parent().is_some() && !is_system(home))
        .collect();
    homes.sort();
    homes.dedup();
    homes
}

/// Service accounts name system folders as their home; those are not home folders.
fn is_system(path: &Path) -> bool {
    // `/tmp` is sealed in every view, so nothing below it needs emptying.
    const SYSTEM: [&str; 10] = [
        "/bin", "/dev", "/proc", "/run", "/sbin", "/sys", "/tmp", "/usr", "/var", "/etc",
    ];
    SYSTEM.iter().any(|root| path.starts_with(root))
}

/// The paths that stand under `/host`: the project folders and what the leader
/// opened. Home tools are not among them; their copies mount at one guest place
/// of wefton instead (see [`plan`]). A path that is a home or holds one is left
/// out. Every opening is judged again at every launch ([`judged_openings`]).
pub fn put_back(
    homes: &[PathBuf],
    projects: &[String],
    opened: &[PathBuf],
    data_dir: &Path,
) -> Vec<PathBuf> {
    view_of(homes, projects, opened, data_dir)
        .0
        .into_iter()
        .map(|entry| entry.path().to_path_buf())
        .collect()
}

/// [`put_back`] with the covers inside every entry, from the one search that
/// let it in, and what the judge kept out. Project roots pass the same judge
/// as openings: no root is a way around it into the view.
pub(crate) fn view_of(
    homes: &[PathBuf],
    projects: &[String],
    opened: &[PathBuf],
    data_dir: &Path,
) -> (Vec<ShownEntry>, Vec<OpeningRefusal>) {
    let (mut shown, mut refused) = (Vec::new(), Vec::new());
    for project in projects {
        let Ok(path) = Path::new(project).canonicalize() else {
            refused.push(OpeningRefusal {
                path: PathBuf::from(project),
                closed: OPEN_MOVED.into(),
            });
            continue;
        };
        // A project root, not an opening: its history is not judged by
        // its content, the same HEAD set the launch scan shares.
        match ShownEntry::judge_scoped(path.clone(), homes, data_dir, std::slice::from_ref(&path)) {
            Ok(entry) => {
                for sub in entry.unsearched() {
                    if !refused.iter().any(|refused| refused.path == *sub) {
                        refused.push(OpeningRefusal {
                            path: sub.clone(),
                            closed: OPEN_UNSEARCHED.into(),
                        });
                    }
                }
                shown.push(entry);
            }
            Err(closed) => refused.push(OpeningRefusal { path, closed }),
        }
    }
    let (standing, mut opening_refusals) = judged_openings(opened, homes, data_dir);
    refused.append(&mut opening_refusals);
    for opening in standing {
        // MAX_HIDDEN counts openings; project roots stand beside them.
        shown.push(opening.shown);
    }
    shown.sort_by(|left, right| left.path().cmp(right.path()));
    // A folder that is already put back brings its contents along.
    let mut top: Vec<ShownEntry> = Vec::new();
    for entry in shown {
        if let Some(known) = top
            .iter_mut()
            .find(|known| entry.path().starts_with(known.path()))
        {
            known.absorb(&entry);
        } else {
            top.push(entry);
        }
    }
    (top, refused)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::test_scratch::Scratch;

    fn rig(name: &str) -> (Scratch, PathBuf, PathBuf) {
        let scratch = Scratch::new(name).unwrap();
        let home = scratch.canonicalize().unwrap().join("home");
        let data = home.join("data");
        std::fs::create_dir_all(home.join("project")).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        (scratch, home, data)
    }

    fn program(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "#!/bin/sh\necho tool\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn make_plan(home: &Path, data: &Path) -> ToolPlan {
        plan(
            home,
            &[home.join("project")],
            &[],
            &[],
            PlanMode::Turn,
            data,
        )
    }

    /// Every row of the ONE table: a project with its marker gets the row's
    /// judged copy mounted at the one guest place — never the home folder.
    #[test]
    fn each_tool_row_answers_to_its_markers() {
        // (marker files to write in the project, rows that must mount)
        let rows: &[(&[&str], &[&str])] = &[
            (&["package.json"], &["nvm", "volta", "fnm"]),
            (&[".nvmrc"], &["nvm"]),
            (&["bun.lockb"], &["bun"]),
            (&["deno.json"], &["deno"]),
            (&["pnpm-lock.yaml"], &["pnpm"]),
            (&["pyproject.toml"], &["pyenv"]),
            (&["uv.lock"], &["uv"]),
            (&["environment.yml"], &["conda"]),
            (&["go.mod"], &["go"]),
            (&[".tool-versions"], &["asdf", "mise"]),
            (&[".sdkmanrc"], &["sdkman"]),
            (&[".java-version"], &["jenv"]),
            (&["Gemfile"], &["rbenv", "rvm"]),
            (&["global.json"], &["dotnet"]),
            (&["pom.xml"], &["java"]),
        ];
        for (markers, expected) in rows {
            let (_scratch, home, data) = rig("home-row");
            for marker in *markers {
                std::fs::write(home.join("project").join(marker), "{}").unwrap();
            }
            for row in TOOL_ROWS {
                if expected.contains(&row.id) {
                    for folder in row.folders {
                        std::fs::create_dir_all(home.join(folder)).unwrap();
                    }
                }
            }
            let planned = make_plan(&home, &data);
            for row in *expected {
                let guest = format!("{GUEST_TOOLS}/{row}");
                let mount = planned
                    .mounts
                    .iter()
                    .find(|mount| mount.guest == guest)
                    .unwrap_or_else(|| {
                        panic!(
                            "marker {markers:?} must mount {row} at {guest}: {:?}",
                            planned
                                .mounts
                                .iter()
                                .map(|mount| &mount.guest)
                                .collect::<Vec<_>>()
                        )
                    });
                #[cfg(target_os = "linux")]
                assert!(
                    mount.host.starts_with(data.join(STORE_DIR).join(row)),
                    "the mount is a judged copy, not the home: {}",
                    mount.host.display()
                );
                #[cfg(not(target_os = "linux"))]
                assert!(
                    mount.host.starts_with(&home),
                    "off Linux the row is judged in place: {}",
                    mount.host.display()
                );
            }
        }
    }

    #[test]
    fn scripts_first_words_trigger_their_rows() {
        let (_scratch, home, data) = rig("home-scripts");
        std::fs::create_dir_all(home.join(".deno")).unwrap();
        std::fs::write(
            home.join("project/package.json"),
            r#"{"scripts": {"test": "deno test --allow-read && echo done"}}"#,
        )
        .unwrap();
        let planned = make_plan(&home, &data);
        assert!(
            planned
                .mounts
                .iter()
                .any(|mount| mount.guest == format!("{GUEST_TOOLS}/deno")),
            "a deno script must bring deno"
        );
        assert!(
            !planned
                .mounts
                .iter()
                .any(|mount| mount.guest == format!("{GUEST_TOOLS}/pyenv")),
            "no Python words, no pyenv"
        );
    }

    #[test]
    fn check_words_trigger_their_rows() {
        let (_scratch, home, data) = rig("home-checkwords");
        std::fs::create_dir_all(home.join(".deno")).unwrap();
        std::fs::write(home.join("project/run.sh"), "#!/bin/sh\necho hi\n").unwrap();
        let rows = rows_for_projects(&[home.join("project")], &home, &["deno"]);
        assert!(rows.iter().any(|row| row.id == "deno"));
        let rows = rows_for_projects(&[home.join("project")], &home, &[]);
        assert!(!rows.iter().any(|row| row.id == "deno"));
        let planned = plan(
            &home,
            &[home.join("project")],
            &["deno"],
            &[],
            PlanMode::Check,
            &data,
        );
        assert!(
            planned
                .mounts
                .iter()
                .any(|mount| mount.guest == format!("{GUEST_TOOLS}/deno")),
            "a deno check must bring deno"
        );
    }

    /// Links in the bin folders resolve to guest places: a program inside a
    /// table row's own folder, or one single admitted file (copied to the
    /// link's place). A link to a private dir brings nothing in and is named.
    #[test]
    fn bin_links_follow_only_tools_and_single_programs() {
        let (_scratch, home, data) = rig("home-binlinks");
        for folder in ["bin", ".pyenv/versions/3.12/bin", "private"] {
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        std::fs::write(home.join("project/pyproject.toml"), "").unwrap();
        let tool = home.join(".pyenv/versions/3.12/bin/python");
        program(&tool);
        std::os::unix::fs::symlink(&tool, home.join("bin/python")).unwrap();
        let solo = home.join("solo-tool");
        program(&solo);
        std::os::unix::fs::symlink(&solo, home.join("bin/solo")).unwrap();
        std::fs::write(home.join("private/notes.txt"), "secret").unwrap();
        std::os::unix::fs::symlink(home.join("private"), home.join("bin/private")).unwrap();
        let planned = make_plan(&home, &data);
        let entry = planned
            .entries
            .iter()
            .find(|entry| entry.name == "python")
            .expect("a tool of the table comes in");
        assert!(
            entry.target.starts_with(GUEST_TOOLS),
            "an absolute link points at its guest place: {}",
            entry.target
        );
        let solo_entry = planned
            .entries
            .iter()
            .find(|entry| entry.name == "solo")
            .expect("a single program comes in");
        assert_eq!(
            solo_entry.target,
            format!("{GUEST_TOOLS}/localbin/bin/solo")
        );
        assert!(
            planned
                .mounts
                .iter()
                .any(|mount| mount.guest == format!("{GUEST_TOOLS}/localbin")),
            "the bin folders copy for their entries"
        );
        assert!(
            !planned.entries.iter().any(|entry| entry.name == "private"),
            "a private dir brings nothing in"
        );
        assert!(
            planned
                .left_out
                .iter()
                .any(|left| left.name == "private" && left.reason == LEFT_NOT_ADMITTED),
            "a refused link is left out and named: {:?}",
            planned
                .left_out
                .iter()
                .map(|left| (&left.name, left.reason))
                .collect::<Vec<_>>()
        );
    }

    /// A link into a refused folder is refused after resolution, and named.
    /// The red list wins over every row.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_link_into_a_refused_folder_is_left_out_and_named() {
        let (_scratch, home, data) = rig("home-redlink");
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        let helper = home.join(".aws/secret-helper");
        program(&helper);
        std::os::unix::fs::symlink(&helper, home.join("bin/helper")).unwrap();
        assert!(
            !may_come_in(&home, &helper, &data),
            "a file in a refused folder does not come in"
        );
        assert!(
            !may_come_in(&home, &home.join("bin/helper"), &data),
            "after the link is resolved, the refused target decides"
        );
        let planned = make_plan(&home, &data);
        assert!(
            !planned.entries.iter().any(|entry| entry.name == "helper"),
            "a refused target gets no entry"
        );
        assert!(
            !planned.mounts.iter().any(|mount| mount.host == helper
                || (mount.host.starts_with(&home) && !mount.host.starts_with(&data))),
            "a refused target gets no mount, and no mount is a home tool path"
        );
        assert!(
            planned
                .left_out
                .iter()
                .any(|left| left.name == "helper" && left.reason == LEFT_RED_LIST),
            "a refused target is left out and named"
        );
        assert!(
            !may_come_in(&home, &home.join(".aws"), &data),
            "the refused folder itself does not come in either"
        );
    }

    /// Programs standing alone at a row folder's root, and rvm wrappers.
    #[test]
    fn root_programs_and_wrappers_become_entries() {
        let (_scratch, home, data) = rig("home-rootprogs");
        std::fs::write(home.join("project/global.json"), "{}").unwrap();
        std::fs::write(home.join("project/pnpm-lock.yaml"), "").unwrap();
        std::fs::write(home.join("project/Gemfile"), "").unwrap();
        program(&home.join(".dotnet/dotnet"));
        program(&home.join(".local/share/pnpm/pnpm"));
        program(&home.join(".rvm/wrappers/ruby-3.3.0/ruby"));
        let planned = make_plan(&home, &data);
        for name in ["dotnet", "pnpm", "ruby"] {
            assert!(
                planned.entries.iter().any(|entry| entry.name == name),
                "{name} must be an entry: {:?}",
                planned
                    .entries
                    .iter()
                    .map(|entry| &entry.name)
                    .collect::<Vec<_>>()
            );
        }
    }

    /// A row brings only what it is. A Node project with a Python user
    /// site beside it does not bring the site; a Python project does.
    #[test]
    fn a_bin_folder_brings_only_its_programs() {
        let (_scratch, home, data) = rig("home-localbin");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        std::fs::create_dir_all(home.join(".nvm")).unwrap();
        std::fs::create_dir_all(home.join(".local/lib/python3.12/site-packages")).unwrap();
        std::fs::create_dir_all(home.join(".cache/pip")).unwrap();
        let planned = make_plan(&home, &data);
        assert!(
            !planned
                .mounts
                .iter()
                .any(|mount| mount.guest == format!("{GUEST_TOOLS}/pyenv")),
            "a Node project brings no Python row"
        );
        std::fs::write(home.join("project/pyproject.toml"), "").unwrap();
        let python = make_plan(&home, &data);
        assert!(
            python
                .mounts
                .iter()
                .any(|mount| mount.guest == format!("{GUEST_TOOLS}/pyenv")),
            "a Python project brings its row"
        );
    }

    /// The notice names used commands, not uninstalled sibling rows. A
    /// script naming an installed tool is quiet; a used tool that is not
    /// installed is named with its row.
    #[test]
    fn missing_names_used_commands_not_uninstalled_rows() {
        let (_scratch, home, data) = rig("home-missing");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        std::fs::write(home.join("project/run.sh"), "#!/bin/sh\nnode index.js\n").unwrap();
        program(&home.join(".nvm/versions/node/v20.0.0/bin/node"));
        let missing = missing_commands(&home.join("project"), &home, &[], &[], &data);
        assert!(
            missing.is_empty(),
            "an installed tool used by a script is not missing: {:?}",
            missing.iter().map(|tool| &tool.command).collect::<Vec<_>>()
        );
        std::fs::write(home.join("project/run.sh"), "#!/bin/sh\nbun run\n").unwrap();
        let missing = missing_commands(&home.join("project"), &home, &[], &[], &data);
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].command, "bun");
        assert_eq!(missing[0].row, Some("bun"));
        assert!(missing[0].found.is_none());
        assert!(missing[0].row_reason.is_none());
    }

    /// A host executable outside the table is found and named.
    #[test]
    fn missing_finds_tools_outside_the_table() {
        let (_scratch, home, data) = rig("home-nontable");
        std::fs::write(home.join("project/run.sh"), "#!/bin/sh\nzig build\n").unwrap();
        program(&home.join("opt/zig/zig"));
        let missing = missing_commands(&home.join("project"), &home, &[], &[], &data);
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].command, "zig");
        assert_eq!(missing[0].found, Some(home.join("opt/zig")));
    }

    /// A folder the leader opened provides its programs by name.
    #[test]
    fn opened_folders_provide_their_programs() {
        let (_scratch, home, data) = rig("home-opened");
        std::fs::write(home.join("project/run.sh"), "#!/bin/sh\nzig build\n").unwrap();
        program(&home.join("opt/zig/zig"));
        let opened = [home.join("opt/zig")];
        let turn = plan(
            &home,
            &[home.join("project")],
            &[],
            &opened,
            PlanMode::Turn,
            &data,
        );
        let entry = turn
            .entries
            .iter()
            .find(|entry| entry.name == "zig")
            .expect("an opened tool is an entry");
        assert_eq!(entry.target, format!("/host{}/opt/zig/zig", home.display()));
        let missing = missing_commands(&home.join("project"), &home, &[], &opened, &data);
        assert!(missing.is_empty(), "an opened tool is not missing");
        let check = plan(
            &home,
            &[home.join("project")],
            &[],
            &opened,
            PlanMode::Check,
            &data,
        );
        let entry = check
            .entries
            .iter()
            .find(|entry| entry.name == "zig")
            .expect("a check sees the opened tool too");
        assert_eq!(entry.target, format!("{GUEST_OPENED}/0/zig"));
        assert!(
            check
                .mounts
                .iter()
                .any(|mount| mount.host == home.join("opt/zig")
                    && mount.guest == format!("{GUEST_OPENED}/0")),
            "a check mounts the opened folder at the guest place"
        );
    }

    /// Home tools stand on PATH after wefton's own, the vendor's and
    /// the projected toolchain, before the system paths.
    #[test]
    fn path_order_wefton_vendor_toolchain_home() {
        assert_eq!(
            path_with_home_tools("/run/wefton-worker/bin:/opt/wefton/codex-path:/usr/bin:/bin"),
            format!("/run/wefton-worker/bin:/opt/wefton/codex-path:{GUEST_BIN}:/usr/bin:/bin")
        );
        assert_eq!(
            path_with_home_tools("/opt/wefton/codex-path:/opt/wefton/rust/bin:/usr/bin:/bin"),
            format!("/opt/wefton/codex-path:/opt/wefton/rust/bin:{GUEST_BIN}:/usr/bin:/bin")
        );
        assert_eq!(
            path_with_home_tools("/bin:/usr/bin"),
            format!("{GUEST_BIN}:/bin:/usr/bin")
        );
        assert_eq!(
            path_with_home_tools("/nowhere"),
            format!("/nowhere:{GUEST_BIN}")
        );
    }

    #[test]
    fn a_plan_appends_one_guest_place_and_a_private_bin() {
        let (_scratch, home, data) = rig("home-argv");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        program(&home.join(".nvm/versions/node/v20.0.0/bin/node"));
        let planned = make_plan(&home, &data);
        let mut args = Vec::new();
        append_plan(&mut args, &planned);
        let guest = format!("{GUEST_TOOLS}/nvm");
        #[cfg(target_os = "linux")]
        assert!(
            args.windows(3).any(|window| {
                window[0] == "--ro-bind"
                    && window[1].starts_with(data.join(STORE_DIR).join("nvm").to_str().unwrap())
                    && window[2] == guest
            }),
            "the row's copy mounts read-only at its guest place: {args:?}"
        );
        #[cfg(not(target_os = "linux"))]
        assert!(
            args.windows(3).any(|window| {
                window[0] == "--ro-bind"
                    && window[1] == home.join(".nvm").display().to_string()
                    && window[2] == guest
            }),
            "off Linux the judged folder is the plan's host: {args:?}"
        );
        assert!(
            args.windows(3).any(|window| {
                window[0] == "--symlink"
                    && window[2] == format!("{GUEST_BIN}/node")
                    && window[1].starts_with("/opt/wefton/tools/nvm/.nvm/")
            }),
            "the entry points at the guest place: {args:?}"
        );
        assert!(
            args.windows(2)
                .any(|window| window == ["--tmpfs", GUEST_BIN]),
            "the private bin folder is fresh per launch: {args:?}"
        );
        assert!(
            args.windows(2)
                .any(|window| window == ["--remount-ro", GUEST_BIN]),
            "the private bin folder is read-only: {args:?}"
        );
        assert!(
            !args.iter().any(|arg| arg.starts_with("/host/")),
            "tools never stand under /host: {args:?}"
        );
    }

    #[test]
    fn guest_dirs_cover_every_row() {
        let dirs = guest_dir_names();
        for folder in [
            "opt/wefton/tools/bin",
            "opt/wefton/tools/opened",
            "opt/wefton/tools/nvm",
            "opt/wefton/tools/pnpm",
            "opt/wefton/tools/go",
            "opt/wefton/tools/localbin",
        ] {
            assert!(dirs.contains(&folder.to_owned()), "{folder}: {dirs:?}");
        }
        assert!(
            !dirs.iter().any(|dir| dir.contains("rust")),
            "rust is projected, never mounted: {dirs:?}"
        );
    }

    #[test]
    fn a_home_puts_back_only_the_project_and_openings() {
        let (_scratch, home, data) = rig("home-putback");
        for folder in ["project/web", "lib", ".nvm", "private", "opened"] {
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        std::fs::write(home.join("project/web/package.json"), "{}").unwrap();
        std::os::unix::fs::symlink(home.join("private"), home.join(".volta")).unwrap();
        let shown = put_back(
            std::slice::from_ref(&home),
            &[home.join("project").display().to_string()],
            &[home.join("opened"), home.clone()],
            &data,
        );
        // The project and the opening; not the home itself, and tools mount
        // at the guest place instead of here.
        assert_eq!(shown, [home.join("opened"), home.join("project")]);
    }

    /// The dispatcher gets no tools; every other turn role gets the same.
    #[test]
    fn only_the_dispatcher_gets_no_tools() {
        let (_scratch, home, data) = rig("home-roles");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        program(&home.join(".nvm/versions/node/v20.0.0/bin/node"));
        let projects = [home.join("project")];
        let none = tools_for_launch(
            "dispatcher",
            PlanMode::Turn,
            &home,
            &projects,
            &[],
            &[],
            &data,
            "/usr/bin:/bin",
        );
        assert!(none.args.is_empty());
        assert!(none.plan.mounts.is_empty() && none.plan.entries.is_empty());
        assert_eq!(none.path, "/usr/bin:/bin");
        for role in ["worker", "reviewer", "researcher", "integrator"] {
            let tools = tools_for_launch(
                role,
                PlanMode::Turn,
                &home,
                &projects,
                &[],
                &[],
                &data,
                "/usr/bin:/bin",
            );
            assert!(
                tools
                    .args
                    .windows(3)
                    .any(|window| window[0] == "--ro-bind" && window[2] == "/opt/wefton/tools/nvm"),
                "{role} mounts the copy: {:?}",
                tools.args
            );
            assert_eq!(
                tools.path,
                format!("{GUEST_BIN}:/usr/bin:/bin"),
                "{role} PATH"
            );
        }
    }

    /// A copy holds only judged content: no sockets, no set-uid bits, links
    /// inside made relative, links out copied only for admitted programs,
    /// nothing from the data folder, all read-only afterwards.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_copy_holds_only_judged_content() {
        use std::os::unix::fs::PermissionsExt;
        let (_scratch, home, data) = rig("home-copyjudge");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        std::fs::create_dir_all(home.join("bin")).unwrap();
        program(&home.join(".nvm/versions/node/v20.0.0/bin/node"));
        // A link inside, made relative.
        std::os::unix::fs::symlink(
            home.join(".nvm/versions/node/v20.0.0/bin/node"),
            home.join(".nvm/versions/node/v20.0.0/bin/node-alias"),
        )
        .unwrap();
        // A listening socket inside the tools.
        let socket = home.join(".nvm/t.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        // A set-uid program.
        let suid = home.join(".nvm/versions/node/v20.0.0/bin/suid-tool");
        program(&suid);
        std::fs::set_permissions(&suid, std::fs::Permissions::from_mode(0o4755)).unwrap();
        // An out-link to an admitted program becomes a copied file; an
        // out-link to a non-program and one into the data folder stay out.
        let solo = home.join("solo-tool");
        program(&solo);
        std::os::unix::fs::symlink(&solo, home.join("bin/solo")).unwrap();
        std::fs::write(home.join("private-note.txt"), "private").unwrap();
        std::os::unix::fs::symlink(home.join("private-note.txt"), home.join("bin/note")).unwrap();
        program(&data.join("data-helper"));
        std::os::unix::fs::symlink(home.join("data/data-helper"), home.join("bin/data-helper"))
            .unwrap();
        let planned = make_plan(&home, &data);
        let copy = planned
            .mounts
            .iter()
            .find(|mount| mount.guest == format!("{GUEST_TOOLS}/nvm"))
            .expect("the row mounts its copy")
            .host
            .clone();
        assert!(
            copy.join(".nvm/versions/node/v20.0.0/bin/node").is_file(),
            "the tool is copied"
        );
        let alias = std::fs::read_link(copy.join(".nvm/versions/node/v20.0.0/bin/node-alias"))
            .expect("the inside link is copied");
        assert!(alias.is_relative(), "an inside link is made relative");
        assert!(
            copy.join(".nvm/t.sock").symlink_metadata().is_err(),
            "no socket is copied"
        );
        let mode = std::fs::metadata(copy.join(".nvm/versions/node/v20.0.0/bin/suid-tool"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o7777, 0o555, "never set-uid bits, read-only");
        let mode = std::fs::metadata(copy.join(".nvm/versions/node/v20.0.0/bin/node"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o7777, 0o555, "copies are read-only afterwards");
        // The bin links.
        let localbin = planned
            .mounts
            .iter()
            .find(|mount| mount.guest == format!("{GUEST_TOOLS}/localbin"))
            .expect("the bin folders copy")
            .host
            .clone();
        assert!(
            localbin.join("bin/solo").is_file()
                && !localbin
                    .join("bin/solo")
                    .symlink_metadata()
                    .unwrap()
                    .file_type()
                    .is_symlink(),
            "an out-link to an admitted program becomes a copied file"
        );
        assert!(
            localbin.join("bin/note").symlink_metadata().is_err(),
            "an out-link to a non-program stays out"
        );
        assert!(
            localbin.join("bin/data-helper").symlink_metadata().is_err(),
            "nothing inside the data folder comes in"
        );
        for (name, reason) in [("note", LEFT_NOT_ADMITTED), ("data-helper", LEFT_RED_LIST)] {
            assert!(
                planned
                    .left_out
                    .iter()
                    .any(|left| left.name == name && left.reason == reason),
                "{name} is left out as {reason}: {:?}",
                planned
                    .left_out
                    .iter()
                    .map(|left| (&left.name, left.reason))
                    .collect::<Vec<_>>()
            );
        }
        assert!(
            !may_come_in(&home, &data.join("data-helper"), &data),
            "the one function refuses the data folder too"
        );
    }

    /// The fingerprint reuses a copy while the sources stand, and rebuilds
    /// beside the old one when they change or the red list grows.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_copy_is_reused_until_its_sources_change() {
        let (_scratch, home, data) = rig("home-fingerprint");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        program(&home.join(".nvm/versions/node/v20.0.0/bin/node"));
        let copy_of = |planned: &ToolPlan| {
            planned
                .mounts
                .iter()
                .find(|mount| mount.guest == format!("{GUEST_TOOLS}/nvm"))
                .expect("the row mounts")
                .host
                .clone()
        };
        let first = copy_of(&make_plan(&home, &data));
        let name = first.file_name().and_then(|name| name.to_str()).unwrap();
        assert!(
            data.join(STORE_DIR)
                .join("nvm")
                .join(format!("{name}.copy.json"))
                .is_file(),
            "the record stands beside the copy"
        );
        let second = copy_of(&make_plan(&home, &data));
        assert_eq!(first, second, "unchanged sources reuse the copy");
        // A new install at the top levels rebuilds beside the old one.
        program(&home.join(".nvm/versions/node/v22.0.0/bin/node"));
        let third = copy_of(&make_plan(&home, &data));
        assert_ne!(third, first, "a new install rebuilds the copy");
        assert!(first.is_dir(), "the old copy stands for running sandboxes");
        // A red list that grew rebuilds too — here it refuses the row.
        std::fs::write(data.join("red-list.txt"), "~/.nvm\n").unwrap();
        let planned = make_plan(&home, &data);
        assert!(
            !planned
                .mounts
                .iter()
                .any(|mount| mount.guest == format!("{GUEST_TOOLS}/nvm")),
            "a refused row mounts nothing"
        );
        let status = planned
            .rows
            .iter()
            .find(|row| row.id == "nvm")
            .expect("the installed row is spoken of");
        assert_eq!(status.reason, ROW_RED_LISTED);
        assert!(
            planned
                .skipped
                .iter()
                .any(|path| path == &home.join(".nvm")),
            "the refused folder is named: {:?}",
            planned.skipped
        );
    }

    /// A row above the copy limit stays out and is named too large: one
    /// sparse file over the per-row limit counts its bytes, not disk.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_row_above_the_copy_limit_is_named_too_large() {
        let (_scratch, home, data) = rig("home-toolarge");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        program(&home.join(".nvm/versions/node/v20.0.0/bin/node"));
        let big = std::fs::File::create(home.join(".nvm/big-cache.bin")).unwrap();
        big.set_len(max_row_copy_bytes() + 1).unwrap();
        drop(big);
        let planned = make_plan(&home, &data);
        assert!(
            !planned
                .mounts
                .iter()
                .any(|mount| mount.guest == format!("{GUEST_TOOLS}/nvm")),
            "a too-large row mounts nothing"
        );
        let status = planned
            .rows
            .iter()
            .find(|row| row.id == "nvm")
            .expect("the installed row is spoken of");
        assert_eq!(status.reason, ROW_TOO_LARGE);
        assert!(
            planned
                .skipped
                .iter()
                .any(|path| path == &home.join(".nvm")),
            "the too-large folder is named: {:?}",
            planned.skipped
        );
    }

    /// A limit from its text: a positive number wins, anything else (unset,
    /// unparsable, zero) means the default.
    #[test]
    fn limits_from_text_take_positive_numbers_else_the_default() {
        for (text, want) in [
            (None, 512),
            (Some(""), 512),
            (Some("  "), 512),
            (Some("0"), 512),
            (Some("-8"), 512),
            (Some("much"), 512),
            (Some("2048"), 2048),
            (Some(" 2048 "), 2048),
        ] {
            assert_eq!(limit_mb_from_text(text, 512), want, "{text:?}");
        }
    }

    /// Three launches over one large file: the first measures and refuses
    /// without writing a byte, the next two neither measure nor copy (the
    /// refusal is remembered under the source's signature), and the missing
    /// tool is named once, with its folder, size, limit and raising command.
    /// The large file stands among the tools: caches are counted apart and
    /// never refuse a row.
    #[cfg(target_os = "linux")]
    #[test]
    fn three_launches_over_a_large_file_write_nothing_and_name_it_once() {
        let (_scratch, home, data) = rig("home-remembered");
        std::fs::write(home.join("project/pyproject.toml"), "").unwrap();
        let big = home.join(".pyenv/versions/3.12.0/lib/big.so");
        std::fs::create_dir_all(big.parent().unwrap()).unwrap();
        let file = std::fs::File::create(&big).unwrap();
        file.set_len(3 * 1024 * 1024 * 1024).unwrap();
        drop(file);
        // The pyenv command no other row names, so the missing tool's row
        // is pyenv. Skipped where the host carries it as a system tool.
        let command = "pyenv";
        if is_executable(Path::new("/usr/bin/pyenv")) || is_executable(Path::new("/bin/pyenv")) {
            eprintln!("SKIP the host carries pyenv as a system tool");
            return;
        }
        if max_row_copy_bytes() >= 3 * 1024 * 1024 * 1024 {
            eprintln!("SKIP the row limit is raised past the fixture");
            return;
        }
        std::fs::write(
            home.join("project/run.sh"),
            format!("#!/bin/sh\n{command} test\n"),
        )
        .unwrap();
        let wchar = || {
            std::fs::read_to_string("/proc/thread-self/io")
                .ok()
                .and_then(|text| {
                    text.lines().find_map(|line| {
                        line.strip_prefix("wchar: ")
                            .and_then(|count| count.trim().parse::<u64>().ok())
                    })
                })
                .unwrap_or(0)
        };
        let before = wchar();
        for round in 1..=3 {
            let planned = make_plan(&home, &data);
            let status = planned
                .rows
                .iter()
                .find(|row| row.id == "pyenv")
                .expect("the installed row is spoken of");
            assert_eq!(status.reason, ROW_TOO_LARGE, "launch {round}");
            assert!(status.too_large.is_some(), "launch {round} names details");
        }
        let written = wchar() - before;
        assert!(
            written < 1024 * 1024,
            "three launches wrote {written} bytes"
        );
        // Nothing stands beside the remembered refusal: no copy, no build.
        let entries: Vec<_> = std::fs::read_dir(data.join(STORE_DIR).join("pyenv"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(entries.len(), 1, "one remembered refusal, nothing else");
        assert!(
            entries[0]
                .file_name()
                .to_str()
                .is_some_and(|name| name.ends_with(REFUSED_SUFFIX)),
            "the refusal is remembered: {:?}",
            entries[0].file_name()
        );
        // The missing tool is named once, with folder, size, limit and the
        // raising command's facts.
        let missing = missing_commands(&home.join("project"), &home, &[], &[], &data);
        assert_eq!(
            missing.len(),
            1,
            "one message: {:?}",
            missing.iter().map(|tool| &tool.command).collect::<Vec<_>>()
        );
        let tool = &missing[0];
        assert_eq!(tool.command, command);
        assert_eq!(tool.row, Some("pyenv"));
        assert!(tool.found.is_none());
        assert_eq!(tool.row_reason, Some(ROW_TOO_LARGE));
        let details = tool.too_large.as_ref().expect("details travel along");
        assert_eq!(details.folder, home.join(".pyenv"));
        assert_eq!(details.bytes, 3 * 1024 * 1024 * 1024);
        assert_eq!(details.limit, max_row_copy_bytes());
        assert!(!details.store);
    }

    /// Threads of one process planning the same row build it once and agree:
    /// the per-row lock serializes the check, the build, the switch and the
    /// prune, so the store never holds a record-less copy and no launch
    /// answers not_checked.
    #[cfg(target_os = "linux")]
    #[test]
    fn threads_planning_one_row_build_it_once_and_agree() {
        let (_scratch, home, data) = rig("home-rowlock");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        program(&home.join(".nvm/versions/node/v20.0.0/bin/node"));
        std::fs::create_dir_all(home.join(".nvm/versions/node/v20.0.0/lib")).unwrap();
        // Some width, so the builds overlap without the lock.
        for n in 0..200 {
            std::fs::write(
                home.join(format!(".nvm/versions/node/v20.0.0/lib/f{n:03}")),
                "x".repeat(1000),
            )
            .unwrap();
        }
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..4 {
                handles.push(scope.spawn(|| {
                    start.wait();
                    plan(
                        &home,
                        &[home.join("project")],
                        &[],
                        &[],
                        PlanMode::Turn,
                        &data,
                    )
                }));
            }
            for handle in handles {
                let planned = handle.join().unwrap();
                let status = planned
                    .rows
                    .iter()
                    .find(|row| row.id == "nvm")
                    .expect("the installed row is spoken of");
                assert_eq!(status.reason, ROW_BROUGHT_IN);
                assert!(
                    planned
                        .mounts
                        .iter()
                        .any(|mount| mount.guest == format!("{GUEST_TOOLS}/nvm")),
                    "every launch mounts the row"
                );
            }
        });
        for entry in std::fs::read_dir(data.join(STORE_DIR).join("nvm"))
            .unwrap()
            .flatten()
        {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if path.is_dir() && !name.starts_with('.') {
                assert!(
                    read_copy_record(&data.join(STORE_DIR).join("nvm"), name).is_some(),
                    "no record-less copy: {}",
                    path.display()
                );
            }
        }
    }

    /// A remembered refusal holds under its own limit only: under another
    /// limit (the environment raised it since) the launch measures again.
    /// A fitting row with a fresh refusal record stays out without measuring.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_remembered_refusal_holds_only_under_its_own_limit() {
        let (_scratch, home, data) = rig("home-stalelimit");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        program(&home.join(".nvm/versions/node/v20.0.0/bin/node"));
        let data = data.canonicalize().unwrap();
        let row = TOOL_ROWS.iter().find(|row| row.id == "nvm").unwrap();
        let folders = vec![home.join(".nvm")];
        let fingerprint = row_fingerprint(&home, &data, row, &folders);
        let row_dir = data.join(STORE_DIR).join("nvm");
        let current = max_row_copy_bytes();
        // A refusal under the current limit holds: the fitting row stays
        // out without measuring or copying again.
        write_too_large(
            &row_dir,
            &fingerprint,
            &TooLarge {
                folder: home.join(".nvm"),
                bytes: current + 1,
                limit: current,
                store: false,
            },
            current + 1,
        );
        let planned = make_plan(&home, &data);
        let status = planned
            .rows
            .iter()
            .find(|row| row.id == "nvm")
            .expect("the installed row is spoken of");
        assert_eq!(status.reason, ROW_TOO_LARGE, "the refusal is remembered");
        assert!(
            status
                .too_large
                .as_ref()
                .is_some_and(|details| details.limit == current),
            "details travel along"
        );
        // A refusal under another limit is not one: the small row is
        // measured again and brought in.
        write_too_large(
            &row_dir,
            &fingerprint,
            &TooLarge {
                folder: home.join(".nvm"),
                bytes: MAX_ROW_COPY_BYTES + 1,
                limit: 1,
                store: false,
            },
            MAX_ROW_COPY_BYTES + 1,
        );
        let planned = make_plan(&home, &data);
        let status = planned
            .rows
            .iter()
            .find(|row| row.id == "nvm")
            .expect("the installed row is spoken of");
        assert_eq!(status.reason, ROW_BROUGHT_IN, "a raised limit re-measures");
    }

    /// A command whose installed row stays out names the row's reason, never
    /// "not installed".
    #[cfg(target_os = "linux")]
    #[test]
    fn missing_names_a_refused_row_as_refused() {
        // `deno` stands in: no test host carries it as a system tool.
        if is_executable(Path::new("/usr/bin/deno")) || is_executable(Path::new("/bin/deno")) {
            eprintln!("SKIP the host carries deno as a system tool");
            return;
        }
        let (_scratch, home, data) = rig("home-missingrow");
        std::fs::write(home.join("project/deno.json"), "{}").unwrap();
        std::fs::write(home.join("project/run.sh"), "#!/bin/sh\ndeno test\n").unwrap();
        program(&home.join(".deno/bin/deno"));
        std::fs::write(data.join("red-list.txt"), "~/.deno\n").unwrap();
        let missing = missing_commands(&home.join("project"), &home, &[], &[], &data);
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].command, "deno");
        assert_eq!(missing[0].row, Some("deno"));
        assert!(missing[0].found.is_none());
        assert_eq!(missing[0].row_reason, Some(ROW_RED_LISTED));
    }

    /// A system tool that is a link (through `/etc/alternatives` or not) is
    /// present, not missing. Skipped where the host has no such tool.
    #[test]
    fn missing_counts_a_symlinked_system_tool_as_present() {
        let linked = std::fs::symlink_metadata("/usr/bin/python3")
            .is_ok_and(|info| info.is_symlink())
            && std::fs::metadata("/usr/bin/python3").is_ok();
        if !linked {
            eprintln!("SKIP the host has no symlinked /usr/bin/python3");
            return;
        }
        let (_scratch, home, data) = rig("home-missingsystem");
        std::fs::write(home.join("project/run.sh"), "#!/bin/sh\npython3 build.py\n").unwrap();
        let missing = missing_commands(&home.join("project"), &home, &[], &[], &data);
        assert!(
            missing.iter().all(|tool| tool.command != "python3"),
            "a symlinked system tool is present: {:?}",
            missing.iter().map(|tool| &tool.command).collect::<Vec<_>>()
        );
    }

    /// An opening swapped after the opening to a refused target stays out of
    /// the view: every launch judges it again.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_swapped_opening_is_judged_again_at_launch() {
        let (_scratch, home, data) = rig("home-swap");
        std::fs::create_dir_all(home.join("project")).unwrap();
        std::fs::write(home.join("opened-note"), "reading notes").unwrap();
        let shown = put_back(
            std::slice::from_ref(&home),
            &[home.join("project").display().to_string()],
            &[home.join("opened-note")],
            &data,
        );
        assert_eq!(shown, [home.join("opened-note"), home.join("project")]);
        // After the opening, the path becomes a link into a refused folder.
        program(&home.join(".aws/secret-helper"));
        std::fs::remove_file(home.join("opened-note")).unwrap();
        std::os::unix::fs::symlink(home.join(".aws/secret-helper"), home.join("opened-note"))
            .unwrap();
        let shown = put_back(
            std::slice::from_ref(&home),
            &[home.join("project").display().to_string()],
            &[home.join("opened-note")],
            &data,
        );
        assert_eq!(
            shown,
            [home.join("project")],
            "the swapped opening stays out: {shown:?}"
        );
    }

    /// A listening socket in an opened folder is covered at its guest place,
    /// for a check and for a turn alike; the folder's tools still resolve.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_opened_socket_is_covered_at_its_guest_place() {
        use std::os::unix::net::UnixListener;
        let (_scratch, home, data) = rig("home-openedsock");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        program(&home.join("opt/zig/zig"));
        let socket = home.join("opt/zig/s");
        let _listener = UnixListener::bind(&socket).unwrap();
        let opened = [home.join("opt/zig")];
        let check = plan(
            &home,
            &[home.join("project")],
            &[],
            &opened,
            PlanMode::Check,
            &data,
        );
        assert!(
            check
                .masks
                .iter()
                .any(|mask| { mask.guest == format!("{GUEST_OPENED}/0/s") && !mask.directory }),
            "the check covers the opened socket: {:?}",
            check
                .masks
                .iter()
                .map(|mask| &mask.guest)
                .collect::<Vec<_>>()
        );
        assert!(
            check.entries.iter().any(|entry| entry.name == "zig"),
            "the opened tool still resolves"
        );
        let turn = plan(
            &home,
            &[home.join("project")],
            &[],
            &opened,
            PlanMode::Turn,
            &data,
        );
        assert!(turn.masks.is_empty(), "the launch covers what it mounts");
    }

    /// Only a folder or a plain file is opened: a pipe is looked at without
    /// waiting for its other end, and one inside a folder is covered.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_pipe_is_never_opened_and_one_inside_is_covered() {
        let (_scratch, home, data) = rig("home-pipe");
        let folder = home.join("opt");
        std::fs::create_dir_all(&folder).unwrap();
        let pipe = folder.join("pipe");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        let homes = [home.clone()];
        assert_eq!(judge_opening(&pipe, &homes, &data), Err(OPEN_PIPE.into()));
        assert_eq!(
            judge_opening(&folder, &homes, &data),
            Ok(vec![(pipe.clone(), false)])
        );
        assert_eq!(
            put_back(&homes, &[], &[pipe, folder.clone()], &data),
            [folder]
        );
    }

    /// Bubblewrap takes 9,000 words: a folder of many pipes is hidden whole,
    /// and an opening with more to hide than fits is out, with the number.
    #[cfg(target_os = "linux")]
    #[test]
    fn five_thousand_pipes_are_one_cover_or_a_sentence() {
        let (_scratch, home, data) = rig("home-pipes");
        let homes = [home.clone()];
        let folder = home.join("opt");
        std::fs::create_dir_all(folder.join("pipes")).unwrap();
        let make = |script: &str| {
            let mut shell = std::process::Command::new("sh");
            shell.args(["-c", script]).current_dir(folder.join("pipes"));
            assert!(shell.status().unwrap().success());
        };
        make("seq 5000 | xargs mkfifo");
        std::fs::write(folder.join("plain"), "").unwrap();
        assert_eq!(
            judge_opening(&folder, &homes, &data),
            Ok(vec![(folder.join("pipes"), true)])
        );
        // One plain file among them: each needs a cover of its own.
        std::fs::write(folder.join("pipes/plain"), "").unwrap();
        let closed = judge_opening(&folder, &homes, &data).unwrap_err();
        assert_eq!(closed.reason, OPEN_TOO_MANY);
        assert!(closed.count > 600, "{}", closed.count);
        make("seq 701 5000 | xargs rm");
        let opened = [folder.clone()];
        let refused = refused_openings(&home, &opened, &data);
        assert_eq!(refused[0].closed.reason, OPEN_TOO_MANY);
        assert_eq!(refused[0].closed.count, 700);
        assert!(put_back(&homes, &[], &opened, &data).is_empty());
    }

    #[test]
    fn a_look_that_does_not_come_back_ends() {
        let limit = std::time::Duration::from_millis(20);
        assert_eq!(within(limit, move || std::thread::sleep(limit * 50)), None);
        assert_eq!(within(limit * 100, || 1), Some(1));
    }

    /// The copy's record (host paths, left-out names) stands beside the
    /// copy, never at its root where the sandbox mounts it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_copy_shows_no_record_to_the_sandbox() {
        let (_scratch, home, data) = rig("home-norecord");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        program(&home.join(".nvm/versions/node/v20.0.0/bin/node"));
        let planned = make_plan(&home, &data);
        let mount = planned
            .mounts
            .iter()
            .find(|mount| mount.guest == format!("{GUEST_TOOLS}/nvm"))
            .expect("nvm mounts");
        assert!(
            !mount.host.join("copy.json").exists(),
            "copy.json must not stand in the mounted copy"
        );
        let row_dir = data.join(STORE_DIR).join("nvm");
        let name = mount
            .host
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap();
        assert!(
            row_dir.join(format!("{name}.copy.json")).is_file(),
            "the record stands beside the copy"
        );
    }

    /// A copy a running sandbox still uses is never pruned, at any
    /// limit: the launch holds a shared kernel lock on the copy's lock file,
    /// and pruning skips what it cannot lock exclusively.
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    #[test]
    fn a_copy_in_use_is_never_pruned() {
        use std::os::unix::io::AsRawFd;
        let (_scratch, home, data) = rig("home-prunehold");
        let _ = &home;
        let row_dir = data.join(STORE_DIR).join("nvm");
        std::fs::create_dir_all(&row_dir).unwrap();
        // Three complete copies, oldest first: without a hold, the oldest
        // goes and the newest older stays.
        for name in ["fp-oldest", "fp-older", "fp-current"] {
            let dir = row_dir.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let record = serde_json::to_vec(&CopyRecord {
                fingerprint: name.to_owned(),
                bytes: 1,
                entries: 1,
                skipped_special: 0,
                left_out: Vec::new(),
                skipped_caches: Vec::new(),
            })
            .unwrap();
            std::fs::write(row_dir.join(format!("{name}.copy.json")), &record).unwrap();
            // Distinct ages: the oldest is pruned first.
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let lock_file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(row_dir.join("fp-oldest.lock"))
            .unwrap();
        // A launch holds the oldest copy shared.
        assert_eq!(
            unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_SH) },
            0
        );
        prune_row(&row_dir, "fp-current");
        assert!(
            row_dir.join("fp-oldest").is_dir(),
            "a held copy is never pruned"
        );
        assert!(row_dir.join("fp-older").is_dir(), "the newest older stays");
        drop(lock_file);
        prune_row(&row_dir, "fp-current");
        assert!(
            !row_dir.join("fp-oldest").exists(),
            "released, the oldest goes"
        );
        assert!(row_dir.join("fp-older").is_dir(), "the newest older stays");
    }

    /// Package caches are counted apart from the row's tools: a big
    /// cache never refuses the interpreter beside it. What is left out is
    /// named on the row, once, for `doctor`.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_big_cache_does_not_refuse_the_row_tools() {
        let (_scratch, home, data) = rig("home-bigcache");
        std::fs::write(home.join("project/pyproject.toml"), "").unwrap();
        program(&home.join(".pyenv/versions/3.12.0/bin/python"));
        // A cache over the row limit (sparse: no disk behind it).
        let big = home.join(".cache/pip/wheels/big.whl");
        std::fs::create_dir_all(big.parent().unwrap()).unwrap();
        let file = std::fs::File::create(&big).unwrap();
        file.set_len(MAX_ROW_COPY_BYTES + 1).unwrap();
        drop(file);
        let planned = plan(
            &home,
            &[home.join("project")],
            &[],
            &[],
            PlanMode::Turn,
            &data,
        );
        assert!(
            planned
                .mounts
                .iter()
                .any(|mount| mount.guest == format!("{GUEST_TOOLS}/pyenv")),
            "the tools come in although the cache is over the limit: {:?}",
            planned
                .rows
                .iter()
                .map(|row| (row.id, row.reason))
                .collect::<Vec<_>>()
        );
        assert!(
            planned.entries.iter().any(|entry| entry.name == "python"),
            "the interpreter is always there"
        );
        let status = planned
            .rows
            .iter()
            .find(|row| row.id == "pyenv")
            .expect("the installed row is spoken of");
        assert!(
            status
                .skipped_caches
                .iter()
                .any(|cache| cache.contains("pip")),
            "what is left out is told once: {:?}",
            status.skipped_caches
        );
    }

    /// A cache that fits its own budget is still copied with the tools.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_small_cache_comes_in_with_the_tools() {
        let (_scratch, home, data) = rig("home-smallcache");
        std::fs::write(home.join("project/pyproject.toml"), "").unwrap();
        program(&home.join(".pyenv/versions/3.12.0/bin/python"));
        std::fs::create_dir_all(home.join(".cache/pip/wheels")).unwrap();
        std::fs::write(home.join(".cache/pip/wheels/small.whl"), "wheel").unwrap();
        let planned = plan(
            &home,
            &[home.join("project")],
            &[],
            &[],
            PlanMode::Turn,
            &data,
        );
        let mount = planned
            .mounts
            .iter()
            .find(|mount| mount.guest == format!("{GUEST_TOOLS}/pyenv"))
            .expect("pyenv mounts");
        assert!(
            mount.host.join(".cache/pip/wheels/small.whl").is_file(),
            "a fitting cache is copied with the tools"
        );
        let status = planned
            .rows
            .iter()
            .find(|row| row.id == "pyenv")
            .expect("the installed row is spoken of");
        assert!(
            status.skipped_caches.is_empty(),
            "nothing left out, nothing told: {:?}",
            status.skipped_caches
        );
    }

    /// A link from a tool folder to a program outside the home stays a
    /// link when its target is visible in the sandbox at the same path; else
    /// it is left out and named.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_link_to_a_system_program_stays_a_link() {
        let shell = std::fs::canonicalize("/bin/sh").unwrap();
        let (_scratch, home, data) = rig("home-keptlink");
        std::fs::write(home.join("project/pyproject.toml"), "").unwrap();
        let venv_bin = home.join(".local/share/pipx/venvs/tool/bin");
        std::fs::create_dir_all(&venv_bin).unwrap();
        std::os::unix::fs::symlink("/bin/sh", venv_bin.join("python")).unwrap();
        std::os::unix::fs::symlink("/etc/hostname", venv_bin.join("notaprogram")).unwrap();
        let planned = plan(
            &home,
            &[home.join("project")],
            &["pipx"],
            &[],
            PlanMode::Turn,
            &data,
        );
        let mount = planned
            .mounts
            .iter()
            .find(|mount| mount.guest == format!("{GUEST_TOOLS}/pipx"))
            .expect("pipx mounts");
        let kept = mount.host.join(".local/share/pipx/venvs/tool/bin/python");
        assert_eq!(
            std::fs::read_link(&kept).unwrap(),
            shell,
            "the link stays, pointing at the same absolute path"
        );
        assert!(
            planned
                .entries
                .iter()
                .any(|entry| entry.name == "python" && entry.target == shell.display().to_string()),
            "the kept program resolves by name: {:?}",
            planned
                .entries
                .iter()
                .map(|entry| (&entry.name, &entry.target))
                .collect::<Vec<_>>()
        );
        assert!(
            planned
                .left_out
                .iter()
                .any(|left| left.name == "notaprogram"),
            "a link to a non-program is left out and named: {:?}",
            planned
                .left_out
                .iter()
                .map(|left| &left.name)
                .collect::<Vec<_>>()
        );
    }

    /// The first words of a command are found in `sh -ec`, `bash -c`,
    /// `bash -lc`, `env A=b prog`, and scripts of several lines.
    #[test]
    fn check_words_are_found_in_every_shell_form() {
        let words = |argv: &[&str]| {
            argv_first_words(&argv.iter().map(|word| word.to_string()).collect::<Vec<_>>())
        };
        assert!(words(&["bash", "-c", "pytest -x"]).contains(&"pytest".to_owned()));
        assert!(words(&["sh", "-ec", "python3 a.py"]).contains(&"python3".to_owned()));
        assert!(words(&["bash", "-lc", "node x"]).contains(&"node".to_owned()));
        assert!(words(&["/bin/bash", "-c", "go test"]).contains(&"go".to_owned()));
        assert!(words(&["sh", "-e", "-c", "ruby x"]).contains(&"ruby".to_owned()));
        assert!(words(&["env", "A=b", "python", "x"]).contains(&"python".to_owned()));
        // `-o` eats its value, attached or next: the `pipefail` is not the
        // program, and the script behind `-c` is still read.
        assert!(
            words(&["bash", "-eo", "pipefail", "-c", "pytest -x"]).contains(&"pytest".to_owned())
        );
        assert!(words(&["bash", "-o", "errexit", "-c", "node x"]).contains(&"node".to_owned()));
        // `env -C dir` eats its folder: the program behind it names the row.
        assert!(words(&["env", "-C", "/tmp", "python", "x"]).contains(&"python".to_owned()));
        assert!(!words(&["env", "-C", "/tmp", "python", "x"]).contains(&"tmp".to_owned()));
        // `env -S "..."` splits into the words the program sees.
        assert!(words(&["env", "-S", "python -u x"]).contains(&"python".to_owned()));
        assert!(words(&["env", "-S", "A=b prog arg"]).contains(&"prog".to_owned()));
        assert!(
            words(&["sh", "-c", "first-cmd a\nsecond-cmd b"])
                .iter()
                .any(|word| word == "first-cmd")
                && words(&["sh", "-c", "first-cmd a\nsecond-cmd b"])
                    .iter()
                    .any(|word| word == "second-cmd"),
            "every line of a script names its program"
        );
        // No script, no words from it: a file argument is not read.
        assert_eq!(words(&["sh", "script.sh"]), ["sh".to_owned()]);
        assert_eq!(words(&["bash", "--rcfile", "x"]), ["bash".to_owned()]);
    }

    /// Through the check's tool detection: `bash -c "python ..."` brings
    /// the Python row, as `sh -c` does.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_bash_check_brings_its_tools() {
        let (_scratch, home, data) = rig("home-bashcheck");
        std::fs::create_dir_all(home.join("project")).unwrap();
        program(&home.join(".pyenv/versions/3.12.0/bin/python"));
        let owned = argv_first_words(
            &["bash", "-c", "python -m pytest"]
                .iter()
                .map(|word| word.to_string())
                .collect::<Vec<_>>(),
        );
        let check_words: Vec<&str> = owned.iter().map(String::as_str).collect();
        let planned = plan(
            &home,
            &[home.join("project")],
            &check_words,
            &[],
            PlanMode::Check,
            &data,
        );
        assert!(
            planned
                .mounts
                .iter()
                .any(|mount| mount.guest == format!("{GUEST_TOOLS}/pyenv")),
            "a bash check names its tools: {check_words:?}"
        );
    }

    /// A socket renamed after bind is covered where it stands.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_renamed_socket_is_covered() {
        use std::os::unix::net::UnixListener;
        let (_scratch, home, data) = rig("home-renamedsock");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        let folder = home.join("opt/tools");
        std::fs::create_dir_all(&folder).unwrap();
        let _listener = UnixListener::bind(folder.join("a.s")).unwrap();
        std::fs::rename(folder.join("a.s"), folder.join("b.s")).unwrap();
        let planned = plan(
            &home,
            &[home.join("project")],
            &[],
            &[folder],
            PlanMode::Check,
            &data,
        );
        assert!(
            planned.opening_refusals.is_empty(),
            "one socket refuses nothing: {:?}",
            planned
                .opening_refusals
                .iter()
                .map(|refused| refused.closed.reason)
                .collect::<Vec<_>>()
        );
        assert!(
            planned
                .masks
                .iter()
                .any(|mask| mask.guest == format!("{GUEST_OPENED}/0/b.s") && !mask.directory),
            "it is covered: {:?}",
            planned
                .masks
                .iter()
                .map(|mask| &mask.guest)
                .collect::<Vec<_>>()
        );
    }

    /// A child that binds `name` by its relative name with `folder` as its
    /// working directory, then sleeps until ended: returns its pid. Only
    /// async-signal-safe calls happen past the fork, and the parent learns
    /// readiness through a pipe.
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    fn fork_relative_binder(folder: &Path, name: &[u8]) -> libc::pid_t {
        use std::os::unix::ffi::OsStrExt;
        let mut pipes = [0; 2];
        assert_eq!(unsafe { libc::pipe(pipes.as_mut_ptr()) }, 0);
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0, "fork");
        if pid == 0 {
            unsafe {
                libc::close(pipes[0]);
                // This child never execs: it must not hoard the test
                // process's descriptors (locks, pipes and sockets of
                // other tests would stay open in it until it dies).
                // Close everything except stdio and the readiness
                // pipe; the socket below is created afterwards.
                // close_range is one syscall (async-signal-safe).
                let keep = pipes[1];
                if keep > 3 {
                    libc::close_range(3, (keep - 1) as u32, 0);
                }
                libc::close_range((keep + 1) as u32, u32::MAX, 0);
                let bytes = folder.as_os_str().as_bytes();
                let mut current = bytes.to_vec();
                current.push(0);
                libc::chdir(current.as_ptr() as *const libc::c_char);
                let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
                let mut addr: libc::sockaddr_un = std::mem::zeroed();
                addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
                let path = std::slice::from_raw_parts_mut(
                    addr.sun_path.as_mut_ptr() as *mut u8,
                    addr.sun_path.len(),
                );
                let len = name.len().min(path.len() - 1);
                path[..len].copy_from_slice(&name[..len]);
                let bound = libc::bind(
                    fd,
                    &addr as *const libc::sockaddr_un as *const libc::sockaddr,
                    (std::mem::size_of::<libc::sa_family_t>() + len + 1) as libc::socklen_t,
                );
                let byte = [u8::from(bound == 0)];
                libc::write(pipes[1], byte.as_ptr() as *const libc::c_void, 1);
                libc::close(pipes[1]);
                if bound == 0 {
                    libc::listen(fd, 1);
                    libc::pause();
                }
                libc::_exit(0);
            }
        }
        unsafe { libc::close(pipes[1]) };
        let mut ready = [0u8; 1];
        let got = unsafe { libc::read(pipes[0], ready.as_mut_ptr() as *mut libc::c_void, 1) };
        unsafe { libc::close(pipes[0]) };
        assert!(
            got == 1 && ready[0] == 1,
            "the child bound its socket relatively"
        );
        pid
    }

    /// End a child this test started itself: the id is checked before.
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    fn end_forked_child(pid: libc::pid_t) {
        assert!(pid > 0, "only a child this test started");
        unsafe {
            libc::kill(pid, libc::SIGKILL);
            let mut status = 0;
            libc::waitpid(pid, &mut status, 0);
        }
    }

    /// Ends a forked binder when it goes out of scope, so a failed
    /// assert never leaks a child that hoards the process's
    /// descriptors until the test binary exits.
    #[cfg(target_os = "linux")]
    struct ForkedChild(libc::pid_t);

    #[cfg(target_os = "linux")]
    impl Drop for ForkedChild {
        fn drop(&mut self) {
            end_forked_child(self.0);
        }
    }

    /// A socket bound by a relative path answers inside a sandbox
    /// although it should be covered. The bind happens in a child with the
    /// opened folder as its working directory, so no thread moves.
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    #[test]
    fn a_relative_bound_socket_is_covered() {
        let (_scratch, home, data) = rig("home-relsock");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        std::fs::create_dir_all(home.join("opt/tools")).unwrap();
        let folder = home.join("opt/tools").canonicalize().unwrap();
        let _child = ForkedChild(fork_relative_binder(&folder, b"r.s"));
        assert!(bound_sockets().unwrap().contains(&folder.join("r.s")));
        let planned = plan(
            &home,
            &[home.join("project")],
            &[],
            std::slice::from_ref(&folder),
            PlanMode::Check,
            &data,
        );
        assert!(
            planned
                .masks
                .iter()
                .any(|mask| mask.guest == format!("{GUEST_OPENED}/0/r.s") && !mask.directory),
            "the relative-bound socket is covered: {:?}",
            planned
                .masks
                .iter()
                .map(|mask| &mask.guest)
                .collect::<Vec<_>>()
        );
    }

    /// A relative filesystem name starting with `@` is covered when a
    /// holder's working folder holds it as a socket file — not skipped as
    /// abstract. (A truly abstract socket has no file and stays skipped.)
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    #[test]
    fn an_at_named_relative_socket_is_covered() {
        let (_scratch, home, data) = rig("home-atsock");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        std::fs::create_dir_all(home.join("opt/tools")).unwrap();
        let folder = home.join("opt/tools").canonicalize().unwrap();
        let _child = ForkedChild(fork_relative_binder(&folder, b"@r.s"));
        assert!(bound_sockets().unwrap().contains(&folder.join("@r.s")));
        let planned = plan(
            &home,
            &[home.join("project")],
            &[],
            std::slice::from_ref(&folder),
            PlanMode::Check,
            &data,
        );
        assert!(
            planned
                .masks
                .iter()
                .any(|mask| mask.guest == format!("{GUEST_OPENED}/0/@r.s") && !mask.directory),
            "the @-named relative socket is covered: {:?}",
            planned
                .masks
                .iter()
                .map(|mask| &mask.guest)
                .collect::<Vec<_>>()
        );
    }

    /// A socket whose name is not UTF-8 or holds a control character is not
    /// spelled in launch arguments, so its opening is refused instead of opened
    /// uncovered.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_socket_that_cannot_be_spelled_refuses_its_opening() {
        for name in [b"a\xffb.s".as_slice(), b"a\x01b.s", b"a\nb.s"] {
            unspelled_socket(name);
        }
    }

    #[cfg(target_os = "linux")]
    fn unspelled_socket(name: &[u8]) {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::net::UnixListener;
        let (_scratch, home, data) = rig("home-utf8sock");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        let folder = home.join("opt/tools");
        std::fs::create_dir_all(&folder).unwrap();
        let name = std::ffi::OsStr::from_bytes(name);
        let _listener = UnixListener::bind(folder.join(name)).unwrap();
        let planned = plan(
            &home,
            &[home.join("project")],
            &[],
            std::slice::from_ref(&folder),
            PlanMode::Check,
            &data,
        );
        assert!(
            planned
                .opening_refusals
                .iter()
                .any(|refused| refused.path == folder
                    && refused.closed.reason == OPENING_UNCOVERABLE),
            "the unspellable opening is refused: mounts={:?} masks={:?}",
            planned
                .mounts
                .iter()
                .map(|mount| &mount.guest)
                .collect::<Vec<_>>(),
            planned
                .masks
                .iter()
                .map(|mask| &mask.guest)
                .collect::<Vec<_>>()
        );
        assert!(
            !planned
                .mounts
                .iter()
                .any(|mount| mount.guest.starts_with(GUEST_OPENED)),
            "nothing of the refused opening mounts"
        );
    }

    /// Through the launch path: what a launch mounts, it holds — the
    /// kernel lock is held while the plan's holds live, and released with
    /// them.
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    #[test]
    fn a_planned_launch_holds_its_copies() {
        // A dropped hold stays locked while a pre-exec child of any thread
        // keeps the descriptor, so this immediate re-take runs with no
        // spawner beside.
        if !crate::self_executable::tests::alone(
            module_path!(),
            "a_planned_launch_holds_its_copies",
        ) {
            return;
        }
        use std::os::unix::io::AsRawFd;
        let (_scratch, home, data) = rig("home-launchhold");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        program(&home.join(".nvm/versions/node/v20.0.0/bin/node"));
        let (planned, hold) = plan_held(
            &home,
            &[home.join("project")],
            &[],
            &[],
            PlanMode::Turn,
            &data,
        );
        assert!(!hold.is_empty(), "a launch with tools holds its copies");
        let mount = planned
            .mounts
            .iter()
            .find(|mount| mount.guest == format!("{GUEST_TOOLS}/nvm"))
            .expect("nvm mounts");
        let name = mount
            .host
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap();
        let probe = std::fs::OpenOptions::new()
            .write(true)
            .open(
                data.join(STORE_DIR)
                    .join("nvm")
                    .join(format!("{name}.lock")),
            )
            .unwrap();
        assert_ne!(
            unsafe { libc::flock(probe.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0,
            "held while the launch lives"
        );
        drop(hold);
        drop(planned);
        assert_eq!(
            unsafe { libc::flock(probe.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0,
            "released with the launch"
        );
        unsafe { libc::flock(probe.as_raw_fd(), libc::LOCK_UN) };
    }

    /// A socket that goes away between plan and launch is no error:
    /// its cover is left out of the launch arguments.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_vanished_socket_is_no_error() {
        use std::os::unix::net::UnixListener;
        let (_scratch, home, data) = rig("home-vanishsock");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        let folder = home.join("opt/tools");
        std::fs::create_dir_all(&folder).unwrap();
        let listener = UnixListener::bind(folder.join("gone.s")).unwrap();
        let planned = plan(
            &home,
            &[home.join("project")],
            &[],
            std::slice::from_ref(&folder),
            PlanMode::Check,
            &data,
        );
        let guest = format!("{GUEST_OPENED}/0/gone.s");
        assert!(
            planned.masks.iter().any(|mask| mask.guest == guest),
            "the live socket is covered"
        );
        drop(listener);
        std::fs::remove_file(folder.join("gone.s")).unwrap();
        let mut args = Vec::new();
        append_plan(&mut args, &planned);
        assert!(
            !args.iter().any(|arg| arg == &guest),
            "a missing socket is no error: {args:?}"
        );
    }

    /// An opened folder with many subfolders is never refused for it:
    /// no walk holds a descriptor per folder, so the file limit is never
    /// reached. The input: 1500 empty subfolders, nofile 1024.
    /// The parent builds the fixture; the narrowed child below runs the plan
    /// in its own process, so no other test shares the narrowed limit.
    #[cfg(target_os = "linux")]
    #[test]
    fn many_subfolders_never_refuse_an_opening() {
        let (_scratch, home, data) = rig("home-manydirs");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        let folder = home.join("opt/tools");
        for n in 0..1500 {
            std::fs::create_dir_all(folder.join(format!("d{n:04}"))).unwrap();
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "home_view::tests::many_subfolders_narrowed_child",
                "--test-threads=1",
            ])
            .env("WEFTON_MANYDIRS_HOME", &home)
            .env("WEFTON_MANYDIRS_PROJECT", home.join("project"))
            .env("WEFTON_MANYDIRS_FOLDER", &folder)
            .env("WEFTON_MANYDIRS_DATA", &data)
            .output()
            .expect("run the narrowed child");
        assert!(
            output.status.success(),
            "the narrowed child passed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// The narrowed half: runs only with its parent's fixture paths
    /// in the environment (skips standalone). Narrows its OWN process file
    /// limit to 1024 and asserts the opening mounts.
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    #[test]
    fn many_subfolders_narrowed_child() {
        let dirs = [
            "WEFTON_MANYDIRS_HOME",
            "WEFTON_MANYDIRS_PROJECT",
            "WEFTON_MANYDIRS_FOLDER",
            "WEFTON_MANYDIRS_DATA",
        ]
        .into_iter()
        .map(std::env::var)
        .collect::<Result<Vec<_>, _>>();
        let Ok(dirs) = dirs else {
            eprintln!("SKIP runs only as the narrowed child of its parent test");
            return;
        };
        let (home, project, folder, data) = (&dirs[0], &dirs[1], &dirs[2], &dirs[3]);
        let mut limits = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limits) },
            0
        );
        if limits.rlim_cur > 1024 {
            let narrowed = libc::rlimit {
                rlim_cur: 1024,
                rlim_max: limits.rlim_max,
            };
            assert_eq!(
                unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &narrowed) },
                0,
                "the child narrows its own file limit"
            );
        }
        let planned = plan(
            Path::new(home),
            &[PathBuf::from(project)],
            &[],
            std::slice::from_ref(&PathBuf::from(folder)),
            PlanMode::Check,
            Path::new(data),
        );
        assert!(
            planned.opening_refusals.is_empty(),
            "1500 subfolders refuse nothing at nofile 1024: {:?}",
            planned
                .opening_refusals
                .iter()
                .map(|refused| refused.closed.reason)
                .collect::<Vec<_>>()
        );
        assert!(
            planned
                .mounts
                .iter()
                .any(|mount| mount.guest == format!("{GUEST_OPENED}/0")),
            "the opening mounts"
        );
        let shown = put_back(
            std::slice::from_ref(&PathBuf::from(home)),
            std::slice::from_ref(project),
            std::slice::from_ref(&PathBuf::from(folder)),
            Path::new(data),
        );
        assert!(
            shown.iter().any(|path| path == &PathBuf::from(folder)),
            "the opening is put back too: {shown:?}"
        );
    }

    /// F2a: caches are fingerprinted, so a dependency fetched on the host
    /// after the first launch reaches the sandbox at the next start.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_new_cache_file_reaches_the_next_start() {
        let (_scratch, home, data) = rig("home-cachefresh");
        std::fs::write(home.join("project/pom.xml"), "").unwrap();
        std::fs::create_dir_all(home.join(".m2/repository/a")).unwrap();
        std::fs::write(home.join(".m2/repository/a/a.jar"), "a").unwrap();
        let first = plan(
            &home,
            &[home.join("project")],
            &[],
            &[],
            PlanMode::Turn,
            &data,
        );
        let mount = first
            .mounts
            .iter()
            .find(|mount| mount.guest == format!("{GUEST_TOOLS}/java"))
            .expect("java mounts");
        assert!(mount.host.join(".m2/repository/a/a.jar").is_file());
        // A dependency fetched on the host after the first launch.
        std::fs::create_dir_all(home.join(".m2/repository/b")).unwrap();
        std::fs::write(home.join(".m2/repository/b/b.jar"), "b").unwrap();
        let second = plan(
            &home,
            &[home.join("project")],
            &[],
            &[],
            PlanMode::Turn,
            &data,
        );
        let mount = second
            .mounts
            .iter()
            .find(|mount| mount.guest == format!("{GUEST_TOOLS}/java"))
            .expect("java mounts");
        assert!(
            mount.host.join(".m2/repository/b/b.jar").is_file(),
            "the newly fetched dependency is inside at the next start"
        );
    }

    /// F2b: a cache skipped as too big is looked at again at every start —
    /// once it fits, it comes in and is no longer told as skipped.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_shrunk_cache_is_looked_at_again() {
        let (_scratch, home, data) = rig("home-cacheshrink");
        std::fs::write(home.join("project/pyproject.toml"), "").unwrap();
        program(&home.join(".pyenv/versions/3.12.0/bin/python"));
        let big = home.join(".cache/pip/wheels/big.whl");
        std::fs::create_dir_all(big.parent().unwrap()).unwrap();
        let file = std::fs::File::create(&big).unwrap();
        file.set_len(MAX_CACHE_COPY_BYTES + 1).unwrap();
        drop(file);
        let planned = plan(
            &home,
            &[home.join("project")],
            &[],
            &[],
            PlanMode::Turn,
            &data,
        );
        let status = planned
            .rows
            .iter()
            .find(|row| row.id == "pyenv")
            .expect("the installed row is spoken of");
        assert!(
            status
                .skipped_caches
                .iter()
                .any(|cache| cache.contains("pip")),
            "the big cache is told once: {:?}",
            status.skipped_caches
        );
        // The person shrinks the cache: small again, looked at again.
        std::fs::remove_file(&big).unwrap();
        std::fs::write(home.join(".cache/pip/wheels/small.whl"), "wheel").unwrap();
        let planned = plan(
            &home,
            &[home.join("project")],
            &[],
            &[],
            PlanMode::Turn,
            &data,
        );
        let mount = planned
            .mounts
            .iter()
            .find(|mount| mount.guest == format!("{GUEST_TOOLS}/pyenv"))
            .expect("pyenv mounts");
        assert!(
            mount.host.join(".cache/pip/wheels/small.whl").is_file(),
            "the shrunk cache comes in"
        );
        let status = planned
            .rows
            .iter()
            .find(|row| row.id == "pyenv")
            .expect("the installed row is spoken of");
        assert!(
            status.skipped_caches.is_empty(),
            "nothing left out, nothing told: {:?}",
            status.skipped_caches
        );
    }

    /// Tools come first — when the tools fit the store but tools plus
    /// caches do not, the row is built without the caches, and the
    /// interpreter is always there. (Sparse files: no disk behind them.)
    #[cfg(target_os = "linux")]
    #[test]
    fn tools_come_first_when_caches_overflow_the_store() {
        let (_scratch, home, data) = rig("home-toolsfirst");
        std::fs::write(home.join("project/pyproject.toml"), "").unwrap();
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        program(&home.join(".nvm/versions/node/v20.0.0/bin/node"));
        program(&home.join(".pyenv/versions/3.12.0/bin/python"));
        let sparse = |path: std::path::PathBuf, len: u64| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::File::create(&path).unwrap().set_len(len).unwrap();
        };
        // 500 + 100 + 500 MiB against a 1024 MiB store: each purse fits,
        // the sum does not.
        sparse(
            home.join(".nvm/versions/node/v20.0.0/lib/tools.bin"),
            500 * 1024 * 1024,
        );
        sparse(
            home.join(".pyenv/versions/3.12.0/lib/tools.bin"),
            100 * 1024 * 1024,
        );
        sparse(home.join(".cache/pip/wheels/cache.bin"), 500 * 1024 * 1024);
        if max_row_copy_bytes() < 512 * 1024 * 1024
            || max_store_bytes() < 1024 * 1024 * 1024
            || max_cache_copy_bytes() < 512 * 1024 * 1024
        {
            eprintln!("SKIP a limit is lowered past the fixture");
            return;
        }
        let planned = plan(
            &home,
            &[home.join("project")],
            &[],
            &[],
            PlanMode::Turn,
            &data,
        );
        for row in ["nvm", "pyenv"] {
            let status = planned
                .rows
                .iter()
                .find(|status| status.id == row)
                .unwrap_or_else(|| panic!("{row} is spoken of"));
            assert_eq!(status.reason, ROW_BROUGHT_IN, "{row} comes in");
        }
        assert!(
            planned.entries.iter().any(|entry| entry.name == "python"),
            "the interpreter is always there"
        );
        let status = planned
            .rows
            .iter()
            .find(|row| row.id == "pyenv")
            .expect("the installed row is spoken of");
        assert!(
            status
                .skipped_caches
                .iter()
                .any(|cache| cache.contains("pip")),
            "the store-skipped cache is told once: {:?}",
            status.skipped_caches
        );
    }

    /// Follow-up 1: an unlistable folder inside a project root or a
    /// reference root is told, as inside an opening: the root stands, and
    /// the unlisted folder is named with OPEN_UNSEARCHED.
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    #[test]
    fn an_unreadable_subfolder_inside_a_project_root_is_told() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::getuid() } == 0 {
            eprintln!("SKIP root enters every folder");
            return;
        }
        let (_scratch, home, data) = rig("home-darkroot");
        let project = home.join("project");
        let reference = home.join("reference");
        let dark_project = project.join("dark");
        let dark_reference = reference.join("dark");
        std::fs::create_dir_all(&dark_project).unwrap();
        std::fs::create_dir_all(&dark_reference).unwrap();
        std::fs::set_permissions(&dark_project, std::fs::Permissions::from_mode(0o000)).unwrap();
        std::fs::set_permissions(&dark_reference, std::fs::Permissions::from_mode(0o000)).unwrap();
        let homes = vec![home.clone()];
        let roots = [
            project.to_string_lossy().into_owned(),
            reference.to_string_lossy().into_owned(),
        ];
        let refused = refused_project_roots(&homes, &roots, &data);
        let (shown, view_refused) = view_of(&homes, &roots, &[], &data);
        std::fs::set_permissions(&dark_project, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&dark_reference, std::fs::Permissions::from_mode(0o700)).unwrap();
        // Both roots stand; each unreadable folder inside them is told.
        for root in [&project, &reference] {
            assert!(
                shown.iter().any(|entry| entry.path() == root),
                "the root stands: {}",
                root.display()
            );
        }
        for (name, refused) in [
            ("refused_project_roots", refused),
            ("view_of", view_refused),
        ] {
            for dark in [&dark_project, &dark_reference] {
                assert!(
                    refused.iter().any(|refused| {
                        refused.path == *dark && refused.closed.reason == OPEN_UNSEARCHED
                    }),
                    "{name} tells the unlisted folder {}: {:?}",
                    dark.display(),
                    refused
                        .iter()
                        .map(|refused| (&refused.path, refused.closed.reason))
                        .collect::<Vec<_>>()
                );
            }
        }
    }

    /// A subfolder nobody can list never refuses the opening: the
    /// opening still mounts, and the subfolder is closed with an empty
    /// cover and told. Skipped for root, whom no folder keeps out.
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    #[test]
    fn an_unreadable_subfolder_never_refuses_an_opening() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::getuid() } == 0 {
            eprintln!("SKIP root enters every folder");
            return;
        }
        let (_scratch, home, data) = rig("home-darkdir");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        let folder = home.join("opt/tools");
        let dark = folder.join("dark");
        std::fs::create_dir_all(&dark).unwrap();
        std::fs::set_permissions(&dark, std::fs::Permissions::from_mode(0o000)).unwrap();
        let planned = plan(
            &home,
            &[home.join("project")],
            &[],
            std::slice::from_ref(&folder),
            PlanMode::Check,
            &data,
        );
        std::fs::set_permissions(&dark, std::fs::Permissions::from_mode(0o700)).unwrap();
        // The opening stands, mounted; the unreadable folder inside it is
        // covered whole and told, never silently skipped.
        assert!(
            planned.opening_refusals.iter().all(|refused| {
                refused.path == dark && refused.closed.reason == OPEN_UNSEARCHED
            }) && !planned.opening_refusals.is_empty(),
            "an unreadable subfolder is covered and told: {:?}",
            planned
                .opening_refusals
                .iter()
                .map(|refused| (&refused.path, refused.closed.reason))
                .collect::<Vec<_>>()
        );
        assert!(
            planned
                .mounts
                .iter()
                .any(|mount| mount.guest == format!("{GUEST_OPENED}/0")),
            "the opening mounts"
        );
        assert!(
            planned.skipped.contains(&dark),
            "the launch record names the unlisted folder: {:?}",
            planned.skipped
        );
        assert!(
            planned.masks.iter().any(|mask| mask.host == dark
                && mask.guest == format!("{GUEST_OPENED}/0/dark")
                && mask.directory),
            "the unlisted folder is covered whole: {:?}",
            planned
                .masks
                .iter()
                .map(|mask| (&mask.host, &mask.guest))
                .collect::<Vec<_>>()
        );
    }

    /// No depth refuses an opening — forty levels mount like one. (The
    /// entries half of the findings is the 200k-file benchmark in the report: no walk,
    /// no count.)
    #[cfg(target_os = "linux")]
    #[test]
    fn a_deep_tree_never_refuses_an_opening() {
        let (_scratch, home, data) = rig("home-deeptree");
        std::fs::write(home.join("project/package.json"), "{}").unwrap();
        let folder = home.join("opt/tools");
        let mut deep = folder.clone();
        for n in 0..40 {
            deep = deep.join(format!("l{n:02}"));
        }
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("note.txt"), "deep").unwrap();
        let planned = plan(
            &home,
            &[home.join("project")],
            &[],
            std::slice::from_ref(&folder),
            PlanMode::Check,
            &data,
        );
        assert!(
            planned.opening_refusals.is_empty(),
            "forty levels refuse nothing: {:?}",
            planned
                .opening_refusals
                .iter()
                .map(|refused| refused.closed.reason)
                .collect::<Vec<_>>()
        );
        assert!(
            planned
                .mounts
                .iter()
                .any(|mount| mount.guest == format!("{GUEST_OPENED}/0")),
            "the opening mounts"
        );
    }

    /// The lock file of a pruned copy is never unlinked: it is empty, and a
    /// waiter may already hold it open. The record beside it goes.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_pruned_copy_keeps_its_empty_lock_file() {
        let (_scratch, home, data) = rig("home-keptlock");
        let _ = &home;
        let row_dir = data.join(STORE_DIR).join("nvm");
        std::fs::create_dir_all(&row_dir).unwrap();
        for (n, name) in ["fp-a", "fp-b", "fp-c"].iter().enumerate() {
            let dir = row_dir.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let record = serde_json::to_vec(&CopyRecord {
                fingerprint: name.to_string(),
                bytes: 1,
                entries: 1,
                skipped_special: 0,
                left_out: Vec::new(),
                skipped_caches: Vec::new(),
            })
            .unwrap();
            std::fs::write(row_dir.join(format!("{name}.copy.json")), &record).unwrap();
            // Distinct ages, oldest first: pruning drops fp-a.
            let age = std::time::SystemTime::now()
                .checked_sub(std::time::Duration::from_secs(30 - n as u64))
                .unwrap();
            std::fs::File::options()
                .write(true)
                .open(row_dir.join(format!("{name}.lock")))
                .unwrap_or_else(|_| {
                    std::fs::File::create(row_dir.join(format!("{name}.lock"))).unwrap()
                });
            std::fs::File::open(&dir)
                .unwrap()
                .set_modified(age)
                .unwrap();
        }
        prune_row(&row_dir, "fp-c");
        assert!(!row_dir.join("fp-a").exists(), "the oldest copy goes");
        assert!(
            row_dir.join("fp-a.lock").is_file(),
            "its lock file stays, never unlinked"
        );
        assert_eq!(
            std::fs::metadata(row_dir.join("fp-a.lock")).unwrap().len(),
            0,
            "the lock file is empty"
        );
        assert!(
            !row_dir.join("fp-a.copy.json").exists(),
            "its record goes with the copy"
        );
        assert!(row_dir.join("fp-b").is_dir(), "the newest older stays");
    }

    /// The socket list parser: names travel as the bytes they have,
    /// whatever they hold; a line that cannot be read is none.
    #[cfg(target_os = "linux")]
    #[test]
    fn socket_table_entries_read_names_as_bytes() {
        let row = |inode: &str, name: &[u8]| {
            let mut line = format!("0000000000000000: 00000002 00000000 00010000 0001 01 {inode} ")
                .into_bytes();
            line.extend_from_slice(name);
            line
        };
        assert_eq!(
            unix_table_entry(&row("1234", b"/tmp/a.s")),
            Some((1234, b"/tmp/a.s".as_slice()))
        );
        assert_eq!(
            unix_table_entry(&row("99", b"rel.s")),
            Some((99, b"rel.s".as_slice()))
        );
        assert_eq!(
            unix_table_entry(&row("7", b"a\x01b.s")),
            Some((7, b"a\x01b.s".as_slice()))
        );
        assert_eq!(
            unix_table_entry(&row("8", b"a\xffb.s")),
            Some((8, b"a\xffb.s".as_slice()))
        );
        // A name with a leading blank keeps it.
        assert_eq!(
            unix_table_entry(&row("9", b" x.s")),
            Some((9, b" x.s".as_slice()))
        );
        // Abstract and unnamed rows parse; the caller skips them.
        assert_eq!(
            unix_table_entry(&row("10", b"@abstract")),
            Some((10, b"@abstract".as_slice()))
        );
        assert_eq!(
            unix_table_entry(&row("11", b"")),
            Some((11, b"".as_slice()))
        );
        // Lines that cannot be read are none, and refuse nothing.
        assert_eq!(unix_table_entry(b"garbage"), None);
        assert_eq!(unix_table_entry(b"a b c"), None);
        assert_eq!(unix_table_entry(&row("nope", b"/tmp/a.s")), None);
    }

    /// A newline in a bound name splits its row of the kernel's list in
    /// two: the rest continues the name, so the real name is covered.
    #[cfg(target_os = "linux")]
    #[test]
    fn socket_table_rows_continue_a_name_across_a_newline() {
        let rows = unix_table_names(
            b"Num RefCount Protocol Flags Type St Inode Path\n\
              0000000000000000: 00000002 00000000 00010000 0001 01 6 /a\nb\n\n\
              0000000000000000: 00000002 00000000 00000000 0001 03 7\n\
              0000000000000000: 00000002 00000000 00010000 0001 01 8 /c\n",
        );
        assert_eq!(
            rows,
            vec![
                (6, b"/a\nb\n".to_vec()),
                (7, Vec::new()),
                (8, b"/c".to_vec())
            ]
        );
        let rows = unix_table_names(
            b"Num\n0000000000000000: 00000002 00000000 00000000 0001 03 7\nstray\n",
        );
        assert_eq!(rows, vec![(7, Vec::new())]);
    }

    /// Restores a process environment variable when it goes out of scope.
    struct EnvGuard {
        key: &'static str,
        old: Option<std::ffi::OsString>,
    }

    impl EnvGuard {
        #[allow(unsafe_code)]
        fn set(key: &'static str, value: &Path) -> Self {
            let old = std::env::var_os(key);
            // SAFETY: the value is restored on drop; no other thread reads
            // this variable for a path below the test's own scratch folder.
            unsafe {
                std::env::set_var(key, value);
            }
            Self { key, old }
        }
    }

    impl Drop for EnvGuard {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            // SAFETY: restores what `set` found, the only mutation of it.
            unsafe {
                match self.old.take() {
                    Some(value) => std::env::set_var(self.key, value),
                    None => std::env::remove_var(self.key),
                }
            }
        }
    }

    /// Nothing is remembered between two starts. A plain file that is
    /// replaced by a directory is looked at again: its secrets and sockets are
    /// covered, never mounted with the first look's empty answer.
    #[cfg(target_os = "linux")]
    #[test]
    fn r3_p1_1_replaced_file_is_looked_at_again() {
        use std::os::unix::net::UnixListener;
        let (_scratch, home, data) = rig("home-r3p11");
        let homes = [home.clone()];
        let notes = home.join("notes.txt");
        std::fs::write(&notes, "hello").unwrap();
        assert_eq!(judge_opening(&notes, &homes, &data), Ok(vec![]));
        std::fs::remove_file(&notes).unwrap();
        std::fs::create_dir(&notes).unwrap();
        std::fs::write(notes.join(".env"), "SECRET_TOKEN=xyz\n").unwrap();
        std::fs::write(notes.join("id_rsa"), "key").unwrap();
        let _listener = UnixListener::bind(notes.join("s")).unwrap();
        let again = judge_opening(&notes, &homes, &data).expect("a folder is judged");
        assert!(
            !again.is_empty(),
            "the replaced file is looked at again, not remembered as empty"
        );
        assert!(
            again.iter().any(|(cover, _)| cover == &notes.join(".env")),
            "the secret is covered: {again:?}"
        );
    }

    /// A folder that cannot be listed (execute-only: entering is
    /// allowed, listing is not) is closed with an empty cover, never silently
    /// skipped; the opening itself still stands.
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    #[test]
    fn r3_p1_2_execute_only_subfolder_is_covered() {
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::UnixListener;
        if unsafe { libc::getuid() } == 0 {
            eprintln!("SKIP root lists every folder");
            return;
        }
        let (_scratch, home, data) = rig("home-r3p12");
        let homes = [home.clone()];
        let folder = home.join("opt/tools");
        let dark = folder.join("dark");
        std::fs::create_dir_all(&dark).unwrap();
        std::fs::write(dark.join(".env"), "SECRET_TOKEN=xyz\n").unwrap();
        let _listener = UnixListener::bind(dark.join("s")).unwrap();
        std::fs::set_permissions(&dark, std::fs::Permissions::from_mode(0o111)).unwrap();
        let judged = judge_opening(&folder, &homes, &data);
        std::fs::set_permissions(&dark, std::fs::Permissions::from_mode(0o700)).unwrap();
        let covers = judged.expect("the opening stands");
        assert!(
            covers.contains(&(dark.clone(), true)),
            "the unlistable folder gets an empty cover: {covers:?}"
        );
    }

    /// An unlistable root opening reports unsearchable, not moved: a
    /// folder that stands but cannot be listed (execute-only or no
    /// rights) is told with OPEN_UNSEARCHED, like an unlistable folder
    /// inside an opening. Skipped for root, whom no folder keeps out.
    #[cfg(target_os = "linux")]
    #[allow(unsafe_code)]
    #[test]
    fn an_unlistable_root_opening_reports_unsearchable() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::getuid() } == 0 {
            eprintln!("SKIP root lists every folder");
            return;
        }
        let (_scratch, home, data) = rig("home-darkroot-opening");
        let homes = [home.clone()];
        for mode in [0o111, 0o000] {
            let folder = home.join(format!("opt-{mode:o}"));
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("note.txt"), "note").unwrap();
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
            let closed = judge_opening(&folder, &homes, &data).unwrap_err();
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(
                closed,
                OPEN_UNSEARCHED.into(),
                "a {mode:o} root opening reports unsearchable"
            );
        }
    }

    /// A path that is gone still reports moved, not unsearchable.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_missing_root_opening_still_reports_moved() {
        let (_scratch, home, data) = rig("home-gone-opening");
        let homes = [home.clone()];
        let gone = home.join("opt/gone");
        assert!(gone.symlink_metadata().is_err(), "the path is not there");
        assert_eq!(
            judge_opening(&gone, &homes, &data),
            Err(OPEN_MOVED.into()),
            "a missing path still reports moved"
        );
    }

    /// A custom `$XDG_RUNTIME_DIR` is refused like the runtime
    /// folders: its parent and its resolved place, not only what is below the
    /// written spelling.
    #[cfg(target_os = "linux")]
    #[test]
    fn r3_p1_4_xdg_runtime_dir_parent_and_link_refused() {
        if !crate::self_executable::tests::alone(
            module_path!(),
            "r3_p1_4_xdg_runtime_dir_parent_and_link_refused",
        ) {
            return;
        }
        let (_scratch, home, data) = rig("home-r3p14");
        let homes = [home.clone()];
        let root = home.parent().unwrap().to_path_buf();
        let session = root.join("session");
        let runtime = session.join("rt");
        std::fs::create_dir_all(&runtime).unwrap();
        let _guard = EnvGuard::set("XDG_RUNTIME_DIR", &runtime);
        assert_eq!(
            judge_opening(&session, &homes, &data).map(|covers| covers.len()),
            Err(Closed {
                reason: OPEN_RUNTIME_FOLDER,
                count: 0
            }),
            "the folder holding the session runtime is refused"
        );
        let real = root.join("real-rt");
        std::fs::create_dir_all(&real).unwrap();
        let link = root.join("rt-link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        drop(_guard);
        let _guard = EnvGuard::set("XDG_RUNTIME_DIR", &link);
        assert_eq!(
            judge_opening(&real, &homes, &data).map(|covers| covers.len()),
            Err(Closed {
                reason: OPEN_RUNTIME_FOLDER,
                count: 0
            }),
            "the resolved place of a linked session runtime is refused"
        );
    }

    /// A secret below an opened folder whose name bubblewrap cannot
    /// spell (a newline, a control character, not UTF-8) refuses the opening
    /// instead of dropping its cover without a word.
    #[cfg(target_os = "linux")]
    #[test]
    fn r3_p1_5_unspellable_secret_refuses_its_opening() {
        use std::os::unix::ffi::OsStringExt;
        let (_scratch, home, data) = rig("home-r3p15");
        let homes = [home.clone()];
        let folder = home.join("opt");
        let newline = folder.join("sub\nname");
        std::fs::create_dir_all(&newline).unwrap();
        std::fs::write(newline.join(".env"), "SECRET_TOKEN=xyz\n").unwrap();
        let closed = judge_opening(&folder, &homes, &data).unwrap_err();
        assert_eq!(
            closed.reason, OPENING_UNCOVERABLE,
            "a newline in a secret path refuses its opening"
        );
        std::fs::remove_dir_all(&newline).unwrap();
        let raw = std::ffi::OsString::from_vec(b"sub\xff".to_vec());
        let foreign = folder.join(raw);
        std::fs::create_dir_all(&foreign).unwrap();
        std::fs::write(foreign.join("id_rsa"), "key").unwrap();
        let closed = judge_opening(&folder, &homes, &data).unwrap_err();
        assert_eq!(
            closed.reason, OPENING_UNCOVERABLE,
            "a non-UTF-8 secret path refuses its opening"
        );
    }

    /// A parent of a not-yet-created data folder is refused like any
    /// data-folder ancestor: before the first `home open` the data folder is
    /// not there yet, but its parents still hold it back.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_missing_data_folder_still_refuses_its_parent() {
        let (_scratch, home, _data) = rig("home-missing-data");
        let homes = [home.clone()];
        let root = home.parent().unwrap().to_path_buf();
        let data = root.join("elsewhere/data-not-created");
        let parent = data.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&parent).unwrap();
        assert!(
            data.symlink_metadata().is_err(),
            "the data folder is not there yet"
        );
        assert!(parent.is_dir(), "its parent is openable");
        let places = never_opened(&homes, &data);
        assert_eq!(
            never_opened_reason(&parent, &places),
            Some(OPEN_DATA_FOLDER),
            "a missing data folder refuses its parent with the data-folder reason"
        );
        assert_eq!(
            judge_opening(&parent, &homes, &data).map(|covers| covers.len()),
            Err(Closed {
                reason: OPEN_DATA_FOLDER,
                count: 0
            }),
            "a missing data folder refuses its parent"
        );
    }

    /// A missing runtime folder refuses no parent: only the data folder
    /// holds its parents back before it is made.
    #[test]
    fn a_missing_runtime_folder_refuses_no_parent() {
        let scratch = Scratch::new("home-missing-runtime").unwrap();
        let root = scratch.canonicalize().unwrap();
        let missing = root.join("nowhere/rt-not-created");
        let parent = missing.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&parent).unwrap();
        assert!(
            missing.symlink_metadata().is_err(),
            "the runtime folder is not there"
        );
        let places = [(missing.clone(), OPEN_RUNTIME_FOLDER)];
        assert_eq!(
            never_opened_reason(&parent, &places),
            None,
            "a missing runtime folder refuses no parent"
        );
    }
}
