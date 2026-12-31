//! What wefton makes directly inside its data folder: the one list, and what each entry
//! IS. `doctor` names what
//! is not, `backup` takes every [`Class::State`] entry and never a [`Class::Secret`] one, and
//! the documentation shows the names. A new file or folder at the top of the data folder has
//! to be added here, with a class: the walk test (`wefton/tests/it/data_layout_walk.rs`) turns
//! red for a name the product makes that has none.

/// Folders.
pub const FOLDERS: &[&str] = &[
    ".disk-inodes",
    "agent-state",
    "audit-archive",
    "audit-segments",
    "batch",
    "browser",
    "browser-control",
    "budget",
    "cache",
    "cargo-cache",
    "cargo-targets",
    "cargo-targets-evicted",
    "config",
    "control",
    "credentials",
    "dispatch-packs",
    "dispatcher",
    "downloads",
    "evidence",
    "home-left-out",
    "host-service",
    "image-cache",
    "image-identities",
    "index",
    "integration",
    "libraries",
    "locks",
    "login",
    "login-codex",
    "logins",
    "logs",
    "message-failures",
    "models",
    "mods",
    "object-leases",
    "plugin-state",
    "prepared-runtimes",
    "project-masks",
    "projects",
    "red-list-acl",
    "replies",
    "reports",
    "review-copies",
    "review-copies-retained",
    "review-trust",
    "runner",
    "runs",
    "runtimes",
    "sandbox",
    "sandbox-hosts",
    "sandbox-probe",
    "scratch",
    "seat-marks",
    "seat-skills",
    "set-aside",
    "skill-source",
    "spaces",
    "temp",
    "tls-roots",
    "tmp",
    "usage",
    "verify",
    "win-space-acl",
    "window-acl",
    "windows-candidate",
    "worktrees",
];

/// Files with a fixed name.
pub const FILES: &[&str] = &[
    ".disk-recovery",
    ".disk-reserve",
    "audit-index.db",
    "audit-segments.json",
    "audit.jsonl",
    "audit.log",
    "check-copy-holds.lock",
    "community-admissions.json",
    "community-audit.jsonl",
    "context.json",
    "credentials.lock",
    "home-note.txt",
    "home-openings.json",
    "index-exclusions.txt",
    "kernel-key-names",
    "launch-times.log",
    "launch-times.log.1",
    "library-registry.lock",
    "local-admissions.json",
    "maintenance.lock",
    "mcp-audit.jsonl",
    "models-missing.json",
    "optimizer.json",
    "optimizer.lock",
    "project-memory.lock",
    "red-list.txt",
    "restore-incomplete",
    "runtime-list.json",
    "runtime-list.seq",
    "sandbox.json",
    "secret.key",
    "update-policies.json",
    "usage-pool-sources.lock",
    "usage.json",
    "usage.lock",
    "wefton.db",
    "wefton.db.init.lock",
    "windows-switch-codex.json",
];

/// Files whose name has a changing part, as `(start, end)` around it: database journals, the
/// lifecycle locks, rotated audit logs, model choices and half-written replacements.
pub const PATTERNS: &[(&str, &str)] = &[
    ("wefton.db-", ""),
    ("audit-index.db-", ""),
    ("lifecycle-claim-", ".lock"),
    ("lifecycle-events-", ".lock"),
    ("lifecycle-relaunch-", ".lock"),
    ("lifecycle-stop-intent-", ".lock"),
    ("lifecycle-trees-", ".lock"),
    ("audit-", ".log"),
    ("audit-", ".log.gz"),
    ("audit-", ".jsonl.gz"),
    (".acp-model-", ""),
    (".audit-migrate-", ""),
    (".context.json.", "-tmp"),
    (".red-list.tmp.", ""),
    (".wefton-", ".tmp"),
    (".wefton-", ".tmp-journal"),
    ("secret.key.", ".tmp"),
    ("audit-segments.json.tmp.", ""),
    ("wefton.db.pre-upgrade-", ".sqlite"),
];

/// Whether wefton makes an entry of this name at the top of its data folder.
pub fn made_by_wefton(name: &str) -> bool {
    let listed = |name: &str| FOLDERS.contains(&name) || FILES.contains(&name);
    listed(name)
        // The lock of a listed file, and its replacement written beside it before it takes
        // its place.
        || name
            .strip_suffix(".tmp")
            .or_else(|| name.strip_suffix(".new"))
            .or_else(|| name.strip_suffix(".lock"))
            // What an interrupted setup left, kept under this name by the next one.
            .or_else(|| name.strip_suffix(".cut"))
            .is_some_and(|whole| FILES.contains(&whole))
        || PATTERNS.iter().any(|(start, end)| {
            name.strip_prefix(start)
                .and_then(|rest| rest.strip_suffix(end))
                .is_some_and(|part| {
                    !part.is_empty()
                        && part
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                })
        })
}

/// Whether the entry is a folder or a file. Patterns only ever match files.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Dir,
    File,
}

/// What an entry IS. `backup create` takes [`Class::State`] and never [`Class::Secret`];
/// `doctor` names
/// [`Class::User`] entries as not wefton's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Class {
    /// Records the installation is made of: databases, the audit log, JSON state, live
    /// working areas. A backup takes these (state folders are walked; `projects` and
    /// `audit-segments` have their own readers; `runtimes` only gives its two list files,
    /// the fetched runtimes beside them are re-downloaded).
    State,
    /// Keys and sign-ins: never in a backup, never leaving the machine. On restore they
    /// are made again or signed in again.
    Secret,
    /// Rebuilt without asking: fetched bytes, indexes, scratch. Skipped by backups; an
    /// external copy tool should skip them too.
    Cache,
    /// Coordination between live processes, including locks, leases, disk space
    /// reservations and the unfinished-restore marker. None carries backup data.
    Lock,
    /// Not wefton's: the person's own files, and the install record `installed`.
    /// Left where it is by uninstall, named by doctor, never in a backup.
    User,
}

/// One row per exact top-level name: `(name, kind, class)`. This and
/// [`PATTERN_CLASSES`] together classify every name in [`FOLDERS`], [`FILES`] and
/// [`PATTERNS`]; the tests below refuse a list entry without a row.
pub const ENTRIES: &[(&str, Kind, Class)] = &[
    (".disk-inodes", Kind::Dir, Class::Lock),
    ("agent-state", Kind::Dir, Class::State),
    ("audit-archive", Kind::Dir, Class::State),
    ("audit-segments", Kind::Dir, Class::State),
    ("batch", Kind::Dir, Class::State),
    ("browser", Kind::Dir, Class::State),
    ("browser-control", Kind::Dir, Class::State),
    ("budget", Kind::Dir, Class::State),
    ("cache", Kind::Dir, Class::Cache),
    ("cargo-cache", Kind::Dir, Class::Cache),
    ("cargo-targets", Kind::Dir, Class::Cache),
    ("cargo-targets-evicted", Kind::Dir, Class::Cache),
    ("config", Kind::Dir, Class::State),
    ("control", Kind::Dir, Class::State),
    ("credentials", Kind::Dir, Class::Secret),
    ("dispatch-packs", Kind::Dir, Class::State),
    ("dispatcher", Kind::Dir, Class::State),
    ("downloads", Kind::Dir, Class::Cache),
    ("evidence", Kind::Dir, Class::State),
    ("home-left-out", Kind::Dir, Class::State),
    ("host-service", Kind::Dir, Class::State),
    ("image-cache", Kind::Dir, Class::Cache),
    ("image-identities", Kind::Dir, Class::State),
    ("index", Kind::Dir, Class::Cache),
    ("integration", Kind::Dir, Class::State),
    ("libraries", Kind::Dir, Class::State),
    ("locks", Kind::Dir, Class::Lock),
    ("login", Kind::Dir, Class::Secret),
    ("login-codex", Kind::Dir, Class::Secret),
    ("logins", Kind::Dir, Class::Secret),
    ("logs", Kind::Dir, Class::Cache),
    ("message-failures", Kind::Dir, Class::State),
    ("models", Kind::Dir, Class::Cache),
    ("mods", Kind::Dir, Class::State),
    ("object-leases", Kind::Dir, Class::Lock),
    ("plugin-state", Kind::Dir, Class::State),
    ("prepared-runtimes", Kind::Dir, Class::Cache),
    ("project-masks", Kind::Dir, Class::Cache),
    ("projects", Kind::Dir, Class::State),
    ("red-list-acl", Kind::Dir, Class::Cache),
    ("replies", Kind::Dir, Class::State),
    ("reports", Kind::Dir, Class::State),
    ("review-copies", Kind::Dir, Class::Cache),
    ("review-copies-retained", Kind::Dir, Class::Cache),
    // One trust folder per review, made anew and removed on drop; a stale
    // one of a dead process is never reused, so no backup takes it.
    ("review-trust", Kind::Dir, Class::Cache),
    ("runner", Kind::Dir, Class::State),
    ("runs", Kind::Dir, Class::State),
    // Cache with one documented exception: `runtime-list.json` and `runtime-list.seq`
    // inside it are State and are the only two files `backup` takes from here.
    ("runtimes", Kind::Dir, Class::Cache),
    ("sandbox", Kind::Dir, Class::State),
    ("sandbox-hosts", Kind::Dir, Class::State),
    ("sandbox-probe", Kind::Dir, Class::Cache),
    ("scratch", Kind::Dir, Class::Cache),
    ("seat-marks", Kind::Dir, Class::Lock),
    // Copies of the approved skills, made anew for each launch.
    ("seat-skills", Kind::Dir, Class::Cache),
    ("set-aside", Kind::Dir, Class::State),
    ("skill-source", Kind::Dir, Class::Cache),
    ("spaces", Kind::Dir, Class::State),
    ("temp", Kind::Dir, Class::Cache),
    ("tls-roots", Kind::Dir, Class::State),
    ("tmp", Kind::Dir, Class::Cache),
    ("usage", Kind::Dir, Class::State),
    ("verify", Kind::Dir, Class::Cache),
    ("win-space-acl", Kind::Dir, Class::Cache),
    ("window-acl", Kind::Dir, Class::Cache),
    ("windows-candidate", Kind::Dir, Class::Cache),
    ("worktrees", Kind::Dir, Class::State),
    (".wefton-made", Kind::File, Class::State),
    (".disk-recovery", Kind::File, Class::Lock),
    (".disk-reserve", Kind::File, Class::Lock),
    ("audit-index.db", Kind::File, Class::Cache),
    ("audit-segments.json", Kind::File, Class::State),
    ("audit.jsonl", Kind::File, Class::State),
    ("audit.log", Kind::File, Class::State),
    ("check-copy-holds.lock", Kind::File, Class::Lock),
    ("community-admissions.json", Kind::File, Class::State),
    ("community-audit.jsonl", Kind::File, Class::State),
    ("context.json", Kind::File, Class::State),
    ("credentials.lock", Kind::File, Class::Lock),
    ("home-note.txt", Kind::File, Class::State),
    ("home-openings.json", Kind::File, Class::State),
    ("index-exclusions.txt", Kind::File, Class::State),
    ("kernel-key-names", Kind::File, Class::Secret),
    ("launch-times.log", Kind::File, Class::Cache),
    ("launch-times.log.1", Kind::File, Class::Cache),
    ("library-registry.lock", Kind::File, Class::Lock),
    ("local-admissions.json", Kind::File, Class::State),
    ("maintenance.lock", Kind::File, Class::Lock),
    ("mcp-audit.jsonl", Kind::File, Class::State),
    ("models-missing.json", Kind::File, Class::State),
    ("optimizer.json", Kind::File, Class::State),
    ("optimizer.lock", Kind::File, Class::Lock),
    ("project-memory.lock", Kind::File, Class::Lock),
    ("red-list.txt", Kind::File, Class::State),
    ("restore-incomplete", Kind::File, Class::Lock),
    ("runtime-list.json", Kind::File, Class::State),
    ("runtime-list.seq", Kind::File, Class::State),
    ("sandbox.json", Kind::File, Class::State),
    ("secret.key", Kind::File, Class::Secret),
    ("update-policies.json", Kind::File, Class::State),
    ("usage-pool-sources.lock", Kind::File, Class::Lock),
    ("usage.json", Kind::File, Class::State),
    ("usage.lock", Kind::File, Class::Lock),
    ("wefton.db", Kind::File, Class::State),
    ("wefton.db.init.lock", Kind::File, Class::Lock),
    ("windows-switch-codex.json", Kind::File, Class::State),
];

/// One row per name pattern: `((start, end), kind, class)`, most specific first: a
/// pre-upgrade snapshot also matches `wefton.db-*`, and both are State.
pub const PATTERN_CLASSES: &[((&str, &str), Kind, Class)] = &[
    (
        ("wefton.db.pre-upgrade-", ".sqlite"),
        Kind::File,
        Class::State,
    ),
    (("wefton.db-", ""), Kind::File, Class::State),
    (("audit-index.db-", ""), Kind::File, Class::Cache),
    (("lifecycle-claim-", ".lock"), Kind::File, Class::Lock),
    (("lifecycle-events-", ".lock"), Kind::File, Class::Lock),
    (("lifecycle-relaunch-", ".lock"), Kind::File, Class::Lock),
    (("lifecycle-stop-intent-", ".lock"), Kind::File, Class::Lock),
    (("lifecycle-trees-", ".lock"), Kind::File, Class::Lock),
    // Rotated audit logs from before the release: State, but `backup` leaves them out
    // and names them, like the pre-upgrade snapshots below them.
    (("audit-", ".log"), Kind::File, Class::State),
    (("audit-", ".log.gz"), Kind::File, Class::State),
    (("audit-", ".jsonl.gz"), Kind::File, Class::State),
    ((".acp-model-", ""), Kind::File, Class::State),
    ((".audit-migrate-", ""), Kind::File, Class::Cache),
    ((".context.json.", "-tmp"), Kind::File, Class::State),
    ((".red-list.tmp.", ""), Kind::File, Class::State),
    ((".wefton-", ".tmp"), Kind::File, Class::State),
    ((".wefton-", ".tmp-journal"), Kind::File, Class::Cache),
    (("secret.key.", ".tmp"), Kind::File, Class::Secret),
    (("audit-segments.json.tmp.", ""), Kind::File, Class::State),
];

fn pattern_part(name: &str, start: &str, end: &str) -> bool {
    name.strip_prefix(start)
        .and_then(|rest| rest.strip_suffix(end))
        .is_some_and(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
}

/// The class of a top-level name, or [`Class::User`] for a name wefton never makes.
/// A listed file's `.lock` is [`Class::Lock`]; its `.tmp`, `.new` and `.cut`
/// replacements keep the file's own class (they are state half written; backup skips
/// them as transient all the same).
pub fn class(name: &str) -> Class {
    if let Some((_, _, found)) = ENTRIES.iter().find(|(row, _, _)| *row == name) {
        return *found;
    }
    if let Some(whole) = name
        .strip_suffix(".lock")
        .filter(|whole| FILES.contains(whole))
    {
        let _ = whole;
        return Class::Lock;
    }
    if let Some(whole) = name
        .strip_suffix(".tmp")
        .or_else(|| name.strip_suffix(".new"))
        .or_else(|| name.strip_suffix(".cut"))
        .filter(|whole| FILES.contains(whole))
    {
        return class(whole);
    }
    if let Some((_, _, found)) = PATTERN_CLASSES
        .iter()
        .find(|((start, end), _, _)| pattern_part(name, start, end))
    {
        return *found;
    }
    Class::User
}

/// Whether the entry is a folder wefton walks into on backup, rather than a single file.
pub fn is_state_dir(name: &str) -> bool {
    ENTRIES
        .iter()
        .any(|(row, kind, found)| *row == name && *kind == Kind::Dir && *found == Class::State)
}
/// The home paths opened to tasks or projects.
pub const HOME_OPENINGS_FILE: &str = "home-openings.json";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_takes_its_own_names_and_no_others() {
        for ours in [
            "wefton.db-wal",
            "lifecycle-trees-0a1b.lock",
            "audit-1-20.log",
            ".acp-model-agent_1",
            "home-openings.json.new",
            "secret.key.9f.tmp",
            "audit.log.lock",
        ] {
            assert!(made_by_wefton(ours), "{ours}");
        }
        for theirs in [
            "mine.txt",
            "Cargo.lock",
            "photos",
            "audit-.log",
            "wefton.db.bak",
            "notes.tmp",
        ] {
            assert!(!made_by_wefton(theirs), "{theirs}");
        }
    }

    #[test]
    fn every_listed_name_has_a_class_and_every_row_is_listed() {
        for name in FOLDERS {
            let row = ENTRIES.iter().find(|(row, _, _)| row == name);
            assert!(row.is_some(), "folder without a class row: {name}");
            assert_eq!(row.unwrap().1, Kind::Dir, "{name}");
        }
        for name in FILES {
            let row = ENTRIES.iter().find(|(row, _, _)| row == name);
            assert!(row.is_some(), "file without a class row: {name}");
            assert_eq!(row.unwrap().1, Kind::File, "{name}");
        }
        for pattern in PATTERNS {
            assert!(
                PATTERN_CLASSES.iter().any(|(row, _, _)| row == pattern),
                "pattern without a class row: {pattern:?}"
            );
        }
        for (row, _, _) in ENTRIES {
            assert!(
                *row == ".wefton-made" || FOLDERS.contains(row) || FILES.contains(row),
                "class row without a list entry: {row}"
            );
        }
        for (row, _, _) in PATTERN_CLASSES {
            assert!(
                PATTERNS.contains(row),
                "pattern class row without a list entry: {row:?}"
            );
        }
    }

    #[test]
    fn class_agrees_with_made_by_wefton_but_for_the_mark() {
        let mut names: Vec<String> = Vec::new();
        names.extend(FOLDERS.iter().map(|name| name.to_string()));
        names.extend(FILES.iter().map(|name| name.to_string()));
        for (start, end) in PATTERNS {
            names.push(format!("{start}0a1b{end}"));
        }
        for base in FILES {
            for suffix in [".tmp", ".new", ".lock", ".cut"] {
                names.push(format!("{base}{suffix}"));
            }
        }
        names.extend(
            [
                "mine.txt",
                "Cargo.lock",
                "photos",
                "installed",
                "audit-.log",
                "notes.tmp",
            ]
            .iter()
            .map(|name| name.to_string()),
        );
        for name in &names {
            let made = made_by_wefton(name);
            let owned = class(name) != Class::User;
            if name == ".wefton-made" {
                assert!(owned && !made, "{name}");
            } else {
                assert_eq!(made, owned, "{name}");
            }
        }
    }

    #[test]
    fn locks_locks_and_secrets_sort_where_backup_needs_them() {
        use Class::*;
        for (name, want) in [
            ("wefton.db", State),
            ("audit.log", State),
            ("optimizer.json", State),
            ("local-admissions.json", State),
            ("budget", State),
            ("usage", State),
            ("mods", State),
            ("libraries", State),
            ("worktrees", State),
            ("spaces", State),
            (".wefton-made", State),
            (".acp-model-agent_1", State),
            ("wefton.db-wal", State),
            ("wefton.db.pre-upgrade-3-to-4-9.sqlite", State),
            ("secret.key", Secret),
            ("secret.key.9f.tmp", Secret),
            ("credentials", Secret),
            ("login", Secret),
            ("logins", Secret),
            ("login-codex", Secret),
            ("kernel-key-names", Secret),
            ("cargo-targets", Cache),
            ("review-trust", Cache),
            ("index", Cache),
            ("models", Cache),
            ("launch-times.log", Cache),
            ("runtimes", Cache),
            (".disk-inodes", Lock),
            (".disk-recovery", Lock),
            (".disk-reserve", Lock),
            (".disk-reserve.notes", User),
            ("usage.lock", Lock),
            ("audit.log.lock", Lock),
            ("locks", Lock),
            ("object-leases", Lock),
            ("restore-incomplete", Lock),
            ("lifecycle-trees-0a1b.lock", Lock),
            ("mine.txt", User),
            ("installed", User),
        ] {
            assert_eq!(class(name), want, "{name}");
        }
        assert!(is_state_dir("budget"));
        assert!(!is_state_dir("wefton.db"));
        assert!(!is_state_dir("runtimes"));
        assert!(!is_state_dir("mine.txt"));
    }
}
