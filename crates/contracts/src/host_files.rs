//! Files that programs on a person's own computer run or obey by themselves, once a change is
//! merged there: an editor, git, a package manager, the CI. Such a change is always reviewed.
//! The rule is the place, not a list of bad names: a path with a part that starts with a dot.
//! The rows only say what runs.
//! 變更合併後，個人電腦上的程式（編輯器、git、套件管理員、CI）會自行執行或遵從的檔案。
//! 這類變更一律審查。判斷依據是位置：路徑中有任何一段以點開頭；下表只說明會執行什麼。

use crate::project_autorun::{Reason, Row, is_place, is_protected, row, why};

const EDITOR: Reason = why(
    "an editor runs its tasks and obeys its settings when the folder is opened",
    "編輯器開啟資料夾時會執行其中的工作並套用設定",
);
const COMMIT: Reason = why(
    "git runs it at the next commit",
    "git 會在下一次提交時執行它",
);
const SHELL: Reason = why(
    "the shell runs it when the folder is entered",
    "進入資料夾時 shell 會執行它",
);
const BUILD: Reason = why(
    "the next build runs the programs it names",
    "下一次建置會執行它指定的程式",
);
const PACKAGES: Reason = why(
    "the package manager obeys it at the next install: other sources, other programs",
    "套件管理員下次安裝時會遵從它：可改用其他來源或程式",
);
const CI: Reason = why(
    "the CI runs it after a push, with the repository's secrets",
    "推送後 CI 會執行它，並帶有儲存庫的機密",
);
const GIT: Reason = why(
    "git obeys it: other sources, filters for files",
    "git 會遵從它：可改用其他來源或檔案過濾器",
);
const CLI: Reason = why(
    "a command-line program loads it by itself at its start",
    "命令列程式啟動時會自行載入",
);
const OTHER: Reason = why(
    "a dot file or folder: programs read such places by themselves",
    "以點開頭的檔案或資料夾：程式會自行讀取這類位置",
);

/// The places by name, with what runs them.
pub const ROWS: &[Row] = &[
    row(".vscode", EDITOR),
    row(".idea", EDITOR),
    row(".devcontainer", EDITOR),
    row(".husky", COMMIT),
    row(".githooks", COMMIT),
    row(".pre-commit-config.yaml", COMMIT),
    row(".envrc", SHELL),
    row(".cargo", BUILD),
    row(".npmrc", PACKAGES),
    row(".pnpmfile.cjs", PACKAGES),
    row(".yarn", PACKAGES),
    row(".yarnrc", PACKAGES),
    row(".yarnrc.yml", PACKAGES),
    row(".github/workflows", CI),
    row(".github/actions", CI),
    row(".gitlab-ci.yml", CI),
    row(".circleci", CI),
    row(".gitmodules", GIT),
    row(".gitattributes", GIT),
];

/// Names that never count, as plain regular files outside of any dot folder. No patterns.
const HARMLESS: &[&str] = &[
    // Lists of names that a program leaves out; nothing in them is run.
    ".gitignore",
    ".dockerignore",
    ".prettierignore",
    ".eslintignore",
    // Indentation and line ends for editors.
    ".editorconfig",
];
/// The same, but only while they are empty: they keep a folder in git.
const HARMLESS_EMPTY: &[&str] = &[".gitkeep", ".keep"];

/// The empty file, as git names it (SHA-1 and SHA-256 repositories).
const EMPTY: &[&str] = &[
    "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391",
    "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813",
];

/// One side of a changed path as `git diff --raw` names it; mode `000000` is "not there".
#[derive(Debug, Clone, Copy)]
pub struct Side<'a> {
    pub mode: &'a str,
    pub oid: &'a str,
}

/// What runs or obeys the file at `path` by itself, or `None` for an ordinary place.
pub fn host_place(path: &str) -> Option<Reason> {
    if !path.split('/').any(|part| part.starts_with('.')) {
        return None;
    }
    let known = ROWS.iter().find(|row| is_place(path, row.place));
    Some(match known {
        Some(row) => row.reason,
        None if is_protected(path) => CLI,
        None => OTHER,
    })
}

/// The same for a change of `path`: any change counts (new, gone, another content, mode or
/// type), except between plain regular files of the few harmless names.
pub fn host_change(path: &str, before: Side<'_>, after: Side<'_>) -> Option<Reason> {
    let reason = host_place(path)?;
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let plain = |side: Side<'_>| {
        side.mode == "000000"
            || side.mode == "100644"
                && (HARMLESS.contains(&name)
                    || HARMLESS_EMPTY.contains(&name) && EMPTY.contains(&side.oid))
    };
    let harmless = host_place(folder).is_none()
        && (HARMLESS.contains(&name) || HARMLESS_EMPTY.contains(&name))
        && plain(before)
        && plain(after);
    (!harmless).then_some(reason)
}

const READ_AS: &str = ", read as ";

/// The name kept for a file that programs find at the place `alias` through a link.
pub fn read_as(path: &str, alias: &str) -> String {
    format!("{path}{READ_AS}{alias}")
}

/// Where programs find the file of a kept name.
pub fn found_at(name: &str) -> &str {
    name.rsplit_once(READ_AS).map_or(name, |(_, alias)| alias)
}

/// Whether the reason is the general one, for a place without a row.
pub fn is_general(reason: Reason) -> bool {
    reason == OTHER
}

#[cfg(test)]
mod tests {
    use super::*;

    const GONE: Side<'_> = Side {
        mode: "000000",
        oid: "0",
    };
    const FILE: Side<'_> = Side {
        mode: "100644",
        oid: "1",
    };

    fn side(mode: &'static str) -> Side<'static> {
        Side { mode, oid: "1" }
    }

    #[test]
    fn a_dot_part_anywhere_counts_and_says_what_runs() {
        for (path, reason) in [
            (".vscode/tasks.json", EDITOR),
            ("app/.VSCODE/settings.json", EDITOR),
            (".husky/pre-commit", COMMIT),
            ("a/.envrc", SHELL),
            (".cargo/config.toml", BUILD),
            (".npmrc", PACKAGES),
            (".github/workflows/ci.yml", CI),
            (".gitmodules", GIT),
            (".claude/settings.json", CLI),
            (".tomorrow/x", OTHER),
            (".github/CODEOWNERS", OTHER),
        ] {
            assert_eq!(host_change(path, GONE, FILE), Some(reason), "{path}");
        }
        for path in ["src/main.rs", "a.b/c.d", "package.json"] {
            assert_eq!(host_change(path, GONE, FILE), None, "{path}");
        }
    }

    #[test]
    fn every_kind_of_change_counts() {
        for (before, after) in [
            (GONE, FILE),
            (FILE, GONE),
            (FILE, side("100755")),
            (FILE, side("120000")),
            (FILE, side("160000")),
        ] {
            assert!(host_change(".vscode/x", before, after).is_some());
        }
    }

    #[test]
    fn the_harmless_names_count_only_as_plain_files() {
        for name in HARMLESS {
            assert_eq!(host_change(name, GONE, FILE), None, "{name}");
            assert_eq!(host_change(&format!("a/{name}"), FILE, GONE), None);
            for mode in ["120000", "100755", "160000"] {
                assert!(host_change(name, FILE, side(mode)).is_some(), "{name}");
                assert!(host_change(name, side(mode), GONE).is_some(), "{name}");
            }
            assert!(host_change(&format!(".vscode/{name}"), GONE, FILE).is_some());
            assert!(host_change(&name.to_uppercase(), GONE, FILE).is_some());
        }
        for name in HARMLESS_EMPTY {
            for oid in EMPTY {
                let empty = Side {
                    mode: "100644",
                    oid,
                };
                assert_eq!(host_change(name, GONE, empty), None, "{name}");
                assert!(host_change(name, empty, FILE).is_some(), "{name}");
            }
            assert!(host_change(name, GONE, FILE).is_some(), "{name}");
        }
    }
}
