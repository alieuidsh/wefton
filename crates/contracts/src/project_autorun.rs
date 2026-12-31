//! Files of a project that a command-line program loads by itself at its start: settings,
//! hooks, plugins, tool servers, a model endpoint. A project nobody has read must not change
//! what the program is, so these are hidden from the agent. One table and one walk, used for
//! the launch, the report and the review copy.
//! 專案中命令列程式啟動時會自行載入的檔案（設定、掛鉤、外掛、工具伺服器、模型端點）：
//! 沒有人讀過的專案不得藉此改變程式，所以對代理隱藏。啟動、回報與審查複本共用同一份表。
//!
//! Every path is judged relative to the project root, at any depth, by the innermost
//! command-line folder. Letter case is ignored.

use std::collections::{BTreeMap, BTreeSet};

/// Why a path is hidden, in both languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reason {
    pub en: &'static str,
    pub zh: &'static str,
}

pub(crate) const fn why(en: &'static str, zh: &'static str) -> Reason {
    Reason { en, zh }
}

/// One row of the table: a place, and why it is hidden.
#[derive(Debug, Clone, Copy)]
pub struct Row {
    pub place: &'static str,
    pub reason: Reason,
}

pub(crate) const fn row(place: &'static str, reason: Reason) -> Row {
    Row { place, reason }
}

const CLI: Reason = why(
    "settings folder of a command-line program",
    "命令列程式的設定資料夾",
);
const PLUGIN: Reason = why("plugin folder", "外掛資料夾");
const HOOKS: Reason = why("hooks run programs by themselves", "掛鉤會自行執行程式");
const AGENTS: Reason = why(
    "agent files can name tool servers and hooks",
    "代理定義檔可指定工具伺服器與掛鉤",
);
const SKILLS: Reason = why(
    "a skill can name hooks and tool servers",
    "技能可指定掛鉤與工具伺服器",
);
const SERVERS: Reason = why("names tool servers", "指定工具伺服器");
const PROMPT: Reason = why(
    "changes the program's own system prompt",
    "會改變程式本身的系統提示",
);
const SETTINGS: Reason = why("program settings", "程式設定");

/// Folders: everything in one is hidden, except clean instruction files and clean skills.
/// A last part ending in `*` is a prefix.
pub const FOLDERS: &[Row] = &[
    row(".claude", CLI),
    row(".claude-plugin", PLUGIN),
    row(".plugin", PLUGIN),
    row(".codex", CLI),
    row(".codex-plugin", PLUGIN),
    row(".muse", CLI),
    row(".muse-plugin", PLUGIN),
    row(".agents", CLI),
    row(".agent", CLI),
    row("_agents", CLI),
    row("_agent", CLI),
    row(".cursor", CLI),
    row(".gemini", CLI),
    row(".pi", CLI),
    row(".opencode", CLI),
    row(".grok", CLI),
    row(".copilot", CLI),
    row(".github/hooks", HOOKS),
    row(".github/agents", AGENTS),
    row(".github/skills", SKILLS),
    row(".github/plugin", PLUGIN),
    row(".github/extensions", PLUGIN),
    row(".github/copilot*", CLI),
];

/// Settings files of the programs, hidden wherever they lie (also inside a clean skill). A row that
/// starts with `/` means the project root only.
pub const SETTINGS_FILES: &[Row] = &[
    row(".mcp.json", SERVERS),
    row(".vscode/mcp.json", SERVERS),
    row(".github/mcp.json", SERVERS),
    row(".github/lsp.json", SERVERS),
    row("/plugins.json", PLUGIN),
    row("project-mcp-runtimes.json", SERVERS),
    row("opencode.json", SETTINGS),
    row("opencode.jsonc", SETTINGS),
    row(".envrc", HOOKS),
    // pi reads these in place of, and after, its own system prompt.
    row(".pi/SYSTEM.md", PROMPT),
    row(".pi/APPEND_SYSTEM.md", PROMPT),
];

/// The most hidden places one command-line folder may need before it is hidden whole.
pub const MAX_PER_FOLDER: usize = 512;
pub const TOO_MANY: Reason = why(
    "hidden whole: more than 512 places in it would have to be hidden one by one",
    "整個資料夾隱藏：其中需要逐一隱藏的位置超過 512 個",
);
const NOT_PLAIN_SKILL: Reason = why(
    "skill whose SKILL.md is not plain instructions",
    "SKILL.md 不是單純指示的技能",
);
const KEY_CONTENT: Reason = why("a private key under another name", "私鑰以其他名稱存放");

/// A file this size or smaller is opened for the content look: a private key
/// copied into the project under a harmless name hides like a secret name,
/// whatever it is called. Uncommitted files only; history stays as it is.
pub const PRIVATE_KEY_CONTENT_MAX_BYTES: u64 = 16 * 1024;

/// How many leading bytes the content look reads: every private-key header
/// below fits in the first 512 bytes, one read.
pub const PRIVATE_KEY_CONTENT_HEAD_BYTES: usize = 512;

/// Whether one line is a private-key header: PEM framing (which covers
/// OpenSSH keys, old and new, and encrypted ones), a PuTTY key file, or an
/// age secret key. A trailing carriage return was stripped by the caller.
fn key_header_line(line: &[u8]) -> bool {
    if line.starts_with(b"PuTTY-User-Key-File-") || line.starts_with(b"AGE-SECRET-KEY-") {
        return true;
    }
    line.starts_with(b"-----BEGIN ")
        && line
            .windows(b"PRIVATE KEY".len())
            .any(|window| window == b"PRIVATE KEY")
}

/// Whether the first bytes of a file are a private-key file: a key header
/// line comes first, past only a byte-order mark, blank lines, `#` comment
/// lines (as `age-keygen` writes), and `PARAMETERS` blocks (as `openssl
/// ecparam -genkey` writes). `head` is the file's first bytes, up to
/// [`PRIVATE_KEY_CONTENT_HEAD_BYTES`]. Anything else first — prose, blank
/// line excepted — means a document that only shows a key, not a key file.
pub fn private_key_header(head: &[u8]) -> bool {
    let head = head.strip_prefix(b"\xef\xbb\xbf").unwrap_or(head);
    let mut lines = head.split(|&byte| byte == b'\n');
    loop {
        let Some(line) = lines.next() else {
            return false;
        };
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() || line.iter().all(|&byte| byte == b' ' || byte == b'\t') {
            continue;
        }
        if line.starts_with(b"#") {
            continue;
        }
        if line.starts_with(b"-----BEGIN ")
            && line
                .windows(b"PARAMETERS".len())
                .any(|window| window == b"PARAMETERS")
        {
            for line in lines.by_ref() {
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                if line.starts_with(b"-----END ") {
                    break;
                }
            }
            continue;
        }
        return key_header_line(line);
    }
}

/// The largest instruction file that is read to be called clean.
pub const MAX_CLEAN_BYTES: usize = 256 * 1024;

const PLAIN_KEYS: &[&str] = &[
    "name",
    "description",
    "title",
    "license",
    "version",
    "author",
    "tags",
    "metadata",
    "argument-hint",
    "globs",
    "paths",
    "alwaysApply",
    "when_to_use",
];

fn unsafe_yaml_value(raw: &str) -> bool {
    let value = raw.trim();
    if value.starts_with(['&', '!', '{', '|', '>']) {
        return true;
    }
    if value.starts_with('[') && !value.ends_with(']') {
        return true;
    }
    if let Some(rest) = value.strip_prefix('"') {
        let mut chars = rest.chars();
        loop {
            match chars.next() {
                None => return true,
                Some('\\') if chars.next().is_none() => return true,
                Some('"') => {
                    return chars
                        .as_str()
                        .trim_start()
                        .chars()
                        .next()
                        .is_some_and(|c| c != '#');
                }
                Some(_) => {}
            }
        }
    }
    if let Some(mut rest) = value.strip_prefix('\'') {
        loop {
            let Some(pos) = rest.find('\'') else {
                return true;
            };
            rest = &rest[pos + 1..];
            if let Some(after) = rest.strip_prefix('\'') {
                rest = after;
                continue;
            }
            return rest.trim_start().chars().next().is_some_and(|c| c != '#');
        }
    }
    false
}

/// Whether the text of an instruction file is only instructions: no front matter, or a front
/// matter whose top-level keys are all harmless. Read line by line; anything that a parser
/// could read another way is not clean.
pub fn is_clean_markdown(bytes: &[u8]) -> bool {
    if bytes.len() > MAX_CLEAN_BYTES {
        return false;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let odd_break = text.contains(['\u{85}', '\u{2028}', '\u{2029}', '\u{feff}'])
        || text
            .split('\r')
            .skip(1)
            .any(|after| !after.starts_with('\n'));
    if odd_break {
        return false;
    }
    let mut lines = text.split('\n').map(|line| line.trim_end_matches('\r'));
    let mut first = lines.next().unwrap_or("");
    if first != "---" {
        // `---` or `+++` that is not exactly the first line is read as front matter by some parsers.
        while first.trim().is_empty() {
            let Some(next) = lines.next() else {
                return true;
            };
            first = next;
        }
        let trimmed = first.trim_start();
        return !trimmed.starts_with("---") && !trimmed.starts_with("+++");
    }
    let mut key_seen = false;
    for line in lines {
        if line == "---" {
            return true;
        }
        if line.contains('\t') {
            return false;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if line.starts_with(' ') || trimmed == "-" || trimmed.starts_with("- ") {
            let item = trimmed.strip_prefix("- ").unwrap_or(trimmed);
            if !key_seen {
                return false;
            }
            if let Some((_, nested)) = item.split_once(':')
                && (nested.is_empty() || nested.starts_with(' '))
            {
                if unsafe_yaml_value(nested) {
                    return false;
                }
            } else if unsafe_yaml_value(item) {
                return false;
            }
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            return false;
        };
        if !PLAIN_KEYS.contains(&key) || !(value.is_empty() || value.starts_with(' ')) {
            return false;
        }
        if unsafe_yaml_value(value) {
            return false;
        }
        key_seen = true;
    }
    false
}

fn parts(path: &str) -> Vec<&str> {
    path.split('/').filter(|part| !part.is_empty()).collect()
}

fn part_is(part: &str, pattern: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => part
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix)),
        None => part.eq_ignore_ascii_case(pattern),
    }
}

/// Whether `path` is `place` or lies in it, at any depth.
pub(crate) fn is_place(path: &str, place: &str) -> bool {
    let (path, pattern) = (parts(path), parts(place));
    path.windows(pattern.len()).any(|here| {
        here.iter()
            .zip(&pattern)
            .all(|(part, want)| part_is(part, want))
    })
}

/// One table row with its place split once per process, not per file: the
/// walk judges every file against every row, and must not allocate there.
struct SplitRow {
    parts: Vec<&'static str>,
    root_only: bool,
    row: &'static Row,
}

fn split_rows(rows: &'static [Row]) -> Vec<SplitRow> {
    rows.iter()
        .map(|row| SplitRow {
            parts: parts(row.place),
            root_only: row.place.starts_with('/'),
            row,
        })
        .collect()
}

fn split_folders() -> &'static [SplitRow] {
    static SPLIT: std::sync::OnceLock<Vec<SplitRow>> = std::sync::OnceLock::new();
    SPLIT.get_or_init(|| split_rows(FOLDERS))
}

fn split_settings() -> &'static [SplitRow] {
    static SPLIT: std::sync::OnceLock<Vec<SplitRow>> = std::sync::OnceLock::new();
    SPLIT.get_or_init(|| split_rows(SETTINGS_FILES))
}

/// The innermost command-line folder of `path`: where it starts, how many parts it has.
fn folder_of(path: &[&str]) -> Option<(usize, usize, Reason)> {
    (0..path.len()).rev().find_map(|at| {
        split_folders().iter().find_map(|row| {
            let here = path.get(at..at + row.parts.len())?;
            here.iter()
                .zip(&row.parts)
                .all(|(part, pattern)| part_is(part, pattern))
                .then_some((at, row.parts.len(), row.row.reason))
        })
    })
}

/// Where the path of a skill ends: a folder directly below the `skills` of a command-line
/// folder whose own path ends at `inside`.
fn skill_end(path: &[&str], inside: usize) -> Option<usize> {
    let skills = |at: usize| {
        path.get(at)
            .is_some_and(|part| part.eq_ignore_ascii_case("skills"))
    };
    let end = match (skills(inside - 1), skills(inside)) {
        (true, _) => inside + 1,
        (_, true) => inside + 2,
        _ => return None,
    };
    (path.len() >= end).then_some(end)
}

fn settings_row(path: &[&str]) -> Option<&'static Row> {
    split_settings()
        .iter()
        .find(|row| {
            path.len().checked_sub(row.parts.len()).is_some_and(|at| {
                (at == 0 || !row.root_only)
                    && path[at..]
                        .iter()
                        .zip(&row.parts)
                        .all(|(part, pattern)| part.eq_ignore_ascii_case(pattern))
            })
        })
        .map(|row| row.row)
}

fn settings_of(path: &[&str]) -> Option<Reason> {
    settings_row(path).map(|row| row.reason)
}

/// Whether a settings file at `path` is spelled as its program opens it; `None` when it is none.
pub fn settings_spelled(path: &str) -> Option<bool> {
    settings_row(&parts(path)).map(|row| path.ends_with(row.place.trim_start_matches('/')))
}

/// Whether `path` is a settings file or lies in a command-line folder (a protected place,
/// hidden or not). A link there must stay inside the project.
pub fn is_protected(path: &str) -> bool {
    let path = parts(path);
    settings_of(&path).is_some() || folder_of(&path).is_some()
}

/// Whether a link at `path` can put something at a protected place: it is one, or its
/// folder is the first part of one.
fn link_matters(path: &str) -> bool {
    is_protected(path)
        || path.rsplit('/').next().is_some_and(|last| {
            [".github", ".vscode"]
                .iter()
                .any(|name| last.eq_ignore_ascii_case(name))
        })
}

/// The one judge for every door (launch, report, a reviewer's repair, delivery, merge): whether
/// the file or folder at `path`, or the link there (`link`), is at a guarded place. A link
/// counts wherever it leads.
pub fn is_guarded(path: &str, link: bool) -> bool {
    is_protected(path) || link && link_matters(path)
}

/// Reason codes of a launch that this table stops. Another try changes nothing: a person has to
/// change the project first.
pub const REFUSED_LINK: &str = "project_autorun_link";
pub const REFUSED_UNREADABLE: &str = "project_autorun_unreadable";
pub const REFUSED_DRIVE: &str = "red_list_drive_workspace";
pub const FINAL_REFUSALS: &[&str] = &[REFUSED_LINK, REFUSED_UNREADABLE, REFUSED_DRIVE];

/// wefton is not signed in for Muse: no seat starts. Rendered through
/// this same table because it is the one door from a launch refusal
/// to what the leader or the person reads; the sign-in is the
/// person's to repair, not the project's.
pub const REFUSED_MUSE_LOGIN: &str = "linux_muse_login_required";
/// Holder changed while an exclusive loan ran; renewed token kept aside.
pub const REFUSED_LOGIN_SIGN_IN_AGAIN: &str = "linux_login_sign_in_again";
/// Could not write the renewed sign-in back to wefton's store (disk full / read-only / unreadable seat).
pub const REFUSED_LOGIN_WRITE_BACK_FAILED: &str = "linux_login_write_back_failed";
/// Could not reach the vendor to check/renew a sign-in (no network, missing program, timeout, busy).
pub const REFUSED_LOGIN_RENEW_UNAVAILABLE: &str = "linux_login_renew_unavailable";

/// Bilingual sentence for sign-in renewal/take-back refusal codes, naming
/// the exact `wefton login <tool>` command when a person has to act.
pub fn login_refusal_sentence(code: &str, runtime: &str) -> Option<String> {
    let command =
        crate::runtime_list::aliases::login_command(runtime).unwrap_or("wefton login codex");
    Some(match code {
        REFUSED_LOGIN_SIGN_IN_AGAIN => format!(
            "the sign-in changed while a turn held it, so the renewed token was kept beside wefton's store; run `{command}` / 回合借用期間登入檔已變更，更新後的憑證已保留在 wefton 存放區旁；請執行 `{command}`"
        ),
        REFUSED_LOGIN_WRITE_BACK_FAILED => format!(
            "could not save the renewed sign-in to wefton's store (disk full, read-only, or unreadable seat file); free space or fix permissions, then retry, or run `{command}` / 無法將更新後的登入寫回 wefton 存放區（磁碟已滿、唯讀或座位檔案無法讀取）；請釋放空間或修正權限後重試，或執行 `{command}`"
        ),
        REFUSED_LOGIN_RENEW_UNAVAILABLE => "could not ask the vendor to renew the sign-in (no network, missing program, timeout, or busy); retrying with growing pauses / 無法向廠商詢問更新登入（無網路、找不到程式、逾時或忙碌）；將逐步拉長間隔自動重試".to_string(),
        _ => return None,
    })
}

/// What the leader or a person reads for such a refusal, with the way out; `None` for any other
/// code. `folder` is where the agent works.
pub fn refusal_text(code: &str, path: Option<&str>, folder: Option<&str>) -> Option<String> {
    const SHOWN: usize = 160;
    let cut = |text: &str| -> String {
        let text = text.escape_debug().to_string();
        text.chars().take(SHOWN).collect()
    };
    let shown = cut(path.unwrap_or("?"));
    let (at, at_zh) = folder.map_or_else(Default::default, |folder| {
        let folder = cut(folder);
        (format!(" in {folder}"), format!("（位於 {folder}）"))
    });
    Some(match code {
        REFUSED_LINK => format!(
            "not started: the link `{shown}`{at} does not lead to a place inside the project. If it is wanted, make it a relative link to a place inside the project; when its target lies in a folder above, open that folder as the project. If not, replace it by a real file or folder, or remove it. Commit that in the project, take the commit into the agent's folder, then send the message again / 未啟動：連結 `{shown}`{at_zh} 沒有指向專案內的位置。若確實需要它，請改成指向專案內位置的相對連結；目標在上層資料夾時，請改以該上層資料夾作為專案開啟。若不需要，請改成真正的檔案或資料夾，或刪除它。在專案中提交這項變更，把該提交帶入代理的資料夾，再重新傳送訊息"
        ),
        REFUSED_UNREADABLE => format!(
            "not started: the project folder{at} cannot be checked ({shown}); make it readable, or remove what is in the way / 未啟動：無法檢查專案資料夾{at_zh}（{shown}）；請讓它可以讀取，或移除造成阻礙的項目"
        ),
        REFUSED_DRIVE if path.is_none() => "not started: the project folder is on a Windows drive and holds a file that must be hidden from agents; give the task to a worker, which gets its own copy, or move the project off the drive / 未啟動：專案資料夾在 Windows 磁碟上，且含有必須對代理隱藏的檔案；請改派有自己複本的 worker，或把專案移出該磁碟".into(),
        REFUSED_DRIVE => format!(
            "not started: `{shown}` cannot be hidden on a Windows drive as it is spelled; rename it to the spelling programs use (lower case, `SKILL.md`, `SYSTEM.md`), or give the task to a worker, which gets its own copy / 未啟動：Windows 磁碟上無法以目前的大小寫隱藏 `{shown}`；請改成程式使用的寫法（小寫、`SKILL.md`、`SYSTEM.md`），或改派有自己複本的 worker"
        ),
        REFUSED_MUSE_LOGIN => "not started: meta.muse is not signed in for wefton; run `wefton login muse`, then send the turn again / 未啟動：wefton 尚未登入 meta.muse；請執行 `wefton login muse` 後重新送出回合".into(),
        _ => return None,
    })
}

fn is_instruction_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".mdc")
}

/// The one rule: why the file at `path` is hidden, or `None`. `clean(other)` says whether
/// `other` is a regular file (no link) with clean instruction text.
pub fn hidden_file(path: &str, clean: &mut dyn FnMut(&str) -> bool) -> Option<Reason> {
    let split = parts(path);
    if let Some(reason) = settings_of(&split) {
        return Some(reason);
    }
    let (at, len, reason) = folder_of(&split)?;
    // A skill is visible or hidden as a whole.
    if let Some(end) = skill_end(&split, at + len).filter(|end| *end < split.len()) {
        let skill = split[..end].join("/");
        return (!clean(&format!("{skill}/SKILL.md"))).then_some(NOT_PLAIN_SKILL);
    }
    let name = split.last().copied().unwrap_or("");
    (!(is_instruction_name(name) && clean(path))).then_some(reason)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Folder,
    Link,
    Other,
}

/// A project as the walk reads it: a folder on disk, or a commit. Paths are `/`-separated
/// and relative to the root (`""`); no link is followed by these calls.
pub trait Tree {
    fn list(&mut self, folder: &str) -> Result<Vec<(String, Kind)>, String>;
    /// At most `limit` bytes of a regular file.
    fn read(&mut self, file: &str, limit: usize) -> Option<Vec<u8>>;
    fn link_target(&mut self, link: &str) -> Option<String>;
    /// What is at `path`, or `None` when nothing is.
    fn kind(&mut self, path: &str) -> Option<Kind>;
    /// Whether `path` is committed in the project's history; `None` when the
    /// tree cannot say. Only uncommitted files get the content look: history
    /// stays as it is treated today.
    fn tracked(&mut self, _path: &str) -> Option<bool> {
        None
    }
    /// The size of the regular file at `file`; `None` when unknown.
    fn size(&mut self, _file: &str) -> Option<u64> {
        None
    }
    /// Whether the regular file at `file` is a private key under another
    /// name: small, and starting with a key header. `None` when the look
    /// itself was impossible (gone, unreadable). The default judges through
    /// `size` and `read`; a tree that can open once overrides this.
    fn content_is_key(&mut self, file: &str) -> Option<bool> {
        if self
            .size(file)
            .is_none_or(|len| len > PRIVATE_KEY_CONTENT_MAX_BYTES)
        {
            return Some(false);
        }
        Some(
            self.read(file, PRIVATE_KEY_CONTENT_HEAD_BYTES)
                .is_some_and(|head| private_key_header(&head)),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hidden {
    /// Where to hide it: a real path inside the project.
    pub path: String,
    pub folder: bool,
    pub reason: Reason,
    /// The regular files that become unseen with it.
    pub files: Vec<String>,
}

impl Hidden {
    /// Whether this entry guards a real secret rather than program
    /// settings the project owns: only a private key under another
    /// name. Every other hidden entry is a program's own settings,
    /// folder, hook or skill, which stays coverable on any drive.
    pub fn is_secret(&self) -> bool {
        self.reason == KEY_CONTENT
    }
}

impl Refusal {
    /// The reason code and the place.
    pub fn code(&self) -> (&'static str, &str) {
        match self {
            Refusal::Link(link) => (REFUSED_LINK, link),
            Refusal::Unreadable(what) => (REFUSED_UNREADABLE, what),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// A link at a protected place that does not lead to a place inside the project.
    Link(String),
    /// A folder that could not be read, or a project past the walk's bounds.
    Unreadable(String),
}

const MAX_ENTRIES: usize = 1_000_000;
const MAX_DEPTH: usize = 64;

struct Walk<'a, T> {
    tree: &'a mut T,
    entries: usize,
    /// Real folders on the way down, so that links cannot loop.
    open: Vec<String>,
    /// The verdict of each skill, by the place of its folder.
    skills: BTreeMap<String, bool>,
}

struct Seen {
    /// Something in here stays visible.
    visible: bool,
    hidden: Vec<Hidden>,
    files: Vec<String>,
}

fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}

/// Where the link at the real path `link` leads, as a real path inside the project that
/// exists and is not an ancestor of the link. Only relative targets that never climb above
/// the root: the sandbox shows the project somewhere else.
fn resolve<T: Tree>(tree: &mut T, link: &str) -> Option<(String, Kind)> {
    let (end, kind) = crate::guarded_set::trace(tree, link).1?;
    if end.is_empty() || link == end || link.starts_with(&format!("{end}/")) {
        return None;
    }
    Some((end, kind?))
}

impl<T: Tree> Walk<'_, T> {
    /// Walk the real folder `real`, judged as if it were at `place`.
    fn folder(&mut self, place: &str, real: &str, depth: usize) -> Result<Seen, Refusal> {
        if depth > MAX_DEPTH {
            return Err(Refusal::Unreadable(real.to_owned()));
        }
        self.open.push(real.to_owned());
        let split = parts(place);
        if folder_of(&split).and_then(|(at, len, _)| skill_end(&split, at + len))
            == Some(split.len())
        {
            let main = join(real, "SKILL.md");
            let clean = match self.tree.kind(&main) {
                Some(Kind::Link) => self.clean_link(&join(place, "SKILL.md"), &main),
                _ => self.clean(&main),
            };
            self.skills.insert(place.to_owned(), clean);
        }
        let entries = self
            .tree
            .list(real)
            .map_err(|_| Refusal::Unreadable(real.to_owned()))?;
        let mut seen = Seen {
            visible: false,
            hidden: Vec::new(),
            files: Vec::new(),
        };
        for (name, kind) in entries {
            self.entries += 1;
            if self.entries > MAX_ENTRIES {
                return Err(Refusal::Unreadable(real.to_owned()));
            }
            if depth == 0 && name == ".git" {
                seen.visible = true;
                continue;
            }
            let at = join(place, &name);
            let found = join(real, &name);
            match kind {
                Kind::Folder => {
                    let below = self.folder(&at, &found, depth + 1)?;
                    self.take(&at, &found, below, &mut seen);
                }
                // A link between plain instruction files is left as it is.
                Kind::Link if is_guarded(&at, true) && self.clean_link(&at, &found) => {
                    seen.visible = true;
                }
                Kind::Link if is_guarded(&at, true) => {
                    let Some((end, kind)) = resolve(self.tree, &found) else {
                        return Err(Refusal::Link(at));
                    };
                    match kind {
                        Kind::Folder => {
                            if self
                                .open
                                .iter()
                                .any(|open| *open == end || open.starts_with(&format!("{end}/")))
                            {
                                return Err(Refusal::Link(at));
                            }
                            let below = self.folder(&at, &end, depth + 1)?;
                            self.take(&at, &end, below, &mut seen);
                        }
                        // A link is never a clean instruction file.
                        _ => self.file(&at, &end, false, &mut seen),
                    }
                    // A link itself is never hidden as part of its folder.
                    seen.visible |= !is_protected(&at);
                }
                Kind::Link => seen.visible = true,
                Kind::Other => self.file(&at, &found, false, &mut seen),
                Kind::File => self.file(&at, &found, true, &mut seen),
            }
        }
        self.open.pop();
        Ok(seen)
    }

    fn clean(&mut self, file: &str) -> bool {
        self.tree
            .read(file, MAX_CLEAN_BYTES + 1)
            .is_some_and(|bytes| is_clean_markdown(&bytes))
    }

    /// Whether the link at the real path `link`, judged as if at `at`, only gives a plain
    /// instruction file a second name: both names are instruction names, and the target is a
    /// clean regular file that the table lets through where it lies.
    fn clean_link(&mut self, at: &str, link: &str) -> bool {
        let named = |path: &str| is_instruction_name(path.rsplit('/').next().unwrap_or(path));
        if !named(at) || settings_of(&parts(at)).is_some() {
            return false;
        }
        let Some((end, Kind::File)) = resolve(self.tree, link) else {
            return false;
        };
        named(&end)
            && self.clean(&end)
            && hidden_file(&end, &mut |other| self.clean(other)).is_none()
    }

    /// Whether the regular file at the real path `found` is a private key
    /// under another name: uncommitted, small, and starting with a key
    /// header. Committed files stay as they are treated today.
    fn key_content(&mut self, found: &str) -> bool {
        if self.tree.tracked(found) != Some(false) {
            return false;
        }
        self.tree.content_is_key(found).is_some_and(|key| key)
    }

    fn file(&mut self, at: &str, found: &str, regular: bool, seen: &mut Seen) {
        let tree = &mut *self.tree;
        let skills = &self.skills;
        let reason = hidden_file(at, &mut |other| {
            if other == at {
                regular
                    && tree
                        .read(found, MAX_CLEAN_BYTES + 1)
                        .is_some_and(|bytes| is_clean_markdown(&bytes))
            } else {
                let skill = other.strip_suffix("/SKILL.md").unwrap_or(other);
                skills.get(skill).copied().unwrap_or(false)
            }
        });
        seen.files.push(found.to_owned());
        match reason {
            Some(reason) => seen.hidden.push(Hidden {
                path: found.to_owned(),
                folder: false,
                reason,
                files: vec![found.to_owned()],
            }),
            None if regular && self.key_content(found) => seen.hidden.push(Hidden {
                path: found.to_owned(),
                folder: false,
                reason: KEY_CONTENT,
                files: vec![found.to_owned()],
            }),
            None => seen.visible = true,
        }
    }

    /// Add what was seen in the folder at `place` to its parent: hidden whole when nothing in
    /// a command-line folder stays visible, or when it would need too many places.
    fn take(&mut self, place: &str, real: &str, below: Seen, seen: &mut Seen) {
        let split = parts(place);
        let in_folder = folder_of(&split);
        let is_root = in_folder.is_some_and(|(at, len, _)| at + len == split.len());
        let whole = match in_folder {
            Some(_) if !below.visible && !below.hidden.is_empty() => {
                below.hidden.first().map(|first| first.reason)
            }
            Some((_, _, reason)) if !below.visible && below.files.is_empty() => Some(reason),
            Some(_) if is_root && below.hidden.len() > MAX_PER_FOLDER => Some(TOO_MANY),
            _ => None,
        };
        match whole {
            Some(reason) => {
                // The folder's mask does not reach a link target that lies elsewhere.
                let inside = format!("{real}/");
                seen.hidden.extend(
                    below
                        .hidden
                        .into_iter()
                        .filter(|hidden| !hidden.path.starts_with(&inside)),
                );
                seen.hidden.push(Hidden {
                    path: real.to_owned(),
                    folder: true,
                    reason,
                    files: below.files.clone(),
                });
            }
            None => {
                seen.visible |= below.visible || below.hidden.is_empty();
                seen.hidden.extend(below.hidden);
            }
        }
        seen.files.extend(below.files);
    }
}

/// Whether the link at `link` is left alone (see [`hidden`]).
pub fn link_is_clean<T: Tree>(tree: &mut T, link: &str) -> bool {
    let mut walk = Walk {
        tree,
        entries: 0,
        open: Vec::new(),
        skills: BTreeMap::new(),
    };
    walk.clean_link(link, link)
}

/// Everything of the project that is hidden from an agent, as real paths inside it.
pub fn hidden<T: Tree>(tree: &mut T) -> Result<Vec<Hidden>, Refusal> {
    let mut walk = Walk {
        tree,
        entries: 0,
        open: Vec::new(),
        skills: BTreeMap::new(),
    };
    let mut found = walk.folder("", "", 0)?.hidden;
    // A place may be reached twice (through a link), and lie below a hidden folder.
    found.sort_by(|a, b| a.path.cmp(&b.path).then(b.folder.cmp(&a.folder)));
    found.dedup_by(|later, first| later.path == first.path);
    let folders: BTreeSet<String> = found
        .iter()
        .filter(|hidden| hidden.folder)
        .map(|hidden| hidden.path.clone())
        .collect();
    found.retain(|hidden| {
        let split = parts(&hidden.path);
        !(1..split.len()).any(|end| folders.contains(&split[..end].join("/")))
    });
    Ok(found)
}

#[cfg(test)]
#[path = "project_autorun_tests.rs"]
mod tests;
