//! One source of truth for a project's main branch reference (`mainRef`).
//!
//! Every caller resolves a project's main branch through this module so that:
//! - legacy rows without `mainRef` use `refs/heads/main` only when that ref exists,
//! - a missing main branch produces ONE refusal everywhere naming the branch and
//!   the command that repairs it, and
//! - no other product file hard-codes `"refs/heads/main"`.

use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::StoredRecord;

/// The single legacy main ref constant used when a project row predates `mainRef`.
const LEGACY_MAIN_REF: &str = "refs/heads/main";
const HEADS_PREFIX: &str = "refs/heads/";
const MAX_REF_BYTES: usize = 1024;

/// A resolved project main branch with its full ref, short branch name, and direct commit OID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedMain {
    pub reference: String,
    pub branch: String,
    pub oid: String,
}

/// Strip `refs/heads/` from a full branch ref; returns the input unchanged if already short.
pub fn short_branch_name(full_ref: &str) -> &str {
    full_ref.strip_prefix(HEADS_PREFIX).unwrap_or(full_ref)
}

/// Display name for sentence-leading labels: preserves `"Main"` for `main`, else the branch name.
pub fn title_branch(branch: &str) -> String {
    if branch == "main" {
        "Main".to_owned()
    } else {
        branch.to_owned()
    }
}

/// Traditional Chinese label for the project's main branch.
pub fn zh_branch(branch: &str) -> String {
    if branch == "main" {
        "主分支".to_owned()
    } else {
        format!("主分支 {branch}")
    }
}

fn invalid_main_ref(input: &str, why: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!(
            "Invalid main branch name '{input}': {why} / 主分支名稱 '{input}' 無效：{why}"
        ),
        details: BTreeMap::from([
            (
                "reason".to_owned(),
                JsonValue::String("main_ref_invalid".to_owned()),
            ),
            ("branch".to_owned(), JsonValue::String(input.to_owned())),
        ]),
    }
}

fn is_valid_short_branch(short: &str) -> bool {
    if short.is_empty()
        || short == "HEAD"
        || short.starts_with('-')
        || short.starts_with('/')
        || short.ends_with('/')
        || short.ends_with('.')
        || short.contains("..")
        || short.contains("@{")
        || short.contains("//")
        || short == "@"
    {
        return false;
    }
    if short.bytes().any(|b| {
        b <= 0x20 || b == 0x7f || matches!(b, b'\\' | b'~' | b'^' | b':' | b'?' | b'*' | b'[')
    }) {
        return false;
    }
    for segment in short.split('/') {
        if segment.is_empty()
            || segment.starts_with('.')
            || segment.ends_with('.')
            || segment.ends_with(".lock")
        {
            return false;
        }
    }
    true
}

/// Normalize a user-supplied branch name or full `refs/heads/...` ref into `refs/heads/<branch>`.
pub fn normalize_main_ref(input: &str) -> Result<String, WeftonError> {
    if input.is_empty() || input != input.trim() || input.chars().any(char::is_control) {
        return Err(invalid_main_ref(
            input,
            "must be a non-empty branch name without whitespace or control characters",
        ));
    }
    let short = if let Some(rest) = input.strip_prefix(HEADS_PREFIX) {
        rest
    } else if input.starts_with("refs/") {
        // A tag or remote ref must never silently select a local branch.
        // Show how to disambiguate a literal branch with this spelling.
        if HEADS_PREFIX.len() + input.len() <= MAX_REF_BYTES && is_valid_short_branch(input) {
            let mut error = invalid_main_ref(input, "must be a local branch under refs/heads/");
            error.message.push_str(&format!(
                ". For a local branch named '{input}', use '{HEADS_PREFIX}{input}' / 若本機分支名稱為「{input}」，請使用「{HEADS_PREFIX}{input}」"
            ));
            return Err(error);
        }
        return Err(invalid_main_ref(
            input,
            "must be a local branch under refs/heads/",
        ));
    } else {
        input
    };
    let full = format!("{HEADS_PREFIX}{short}");
    if full.len() > MAX_REF_BYTES || !is_valid_short_branch(short) {
        return Err(invalid_main_ref(input, "not a valid Git branch name"));
    }
    Ok(full)
}

/// Read and validate `mainRef` from a stored project row. `None` or `Null` means legacy project.
pub fn stored_main_ref(fields: &BTreeMap<String, JsonValue>) -> Result<Option<&str>, WeftonError> {
    match fields.get("mainRef") {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::String(value)) => {
            if !value.starts_with(HEADS_PREFIX) || normalize_main_ref(value).is_err() {
                return Err(WeftonError {
                    code: ErrorCode::IntegrityFailure,
                    message: format!(
                        "Stored project mainRef '{value}' is invalid / 儲存的專案 mainRef '{value}' 無效"
                    ),
                    details: BTreeMap::from([
                        (
                            "reason".to_owned(),
                            JsonValue::String("main_ref_invalid".to_owned()),
                        ),
                        ("mainRef".to_owned(), JsonValue::String(value.clone())),
                    ]),
                });
            }
            Ok(Some(value.as_str()))
        }
        Some(_) => Err(WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: "Stored project mainRef is not a string / 儲存的專案 mainRef 不是字串"
                .to_owned(),
            details: BTreeMap::from([(
                "reason".to_owned(),
                JsonValue::String("main_ref_invalid".to_owned()),
            )]),
        }),
    }
}

/// Return the stored `mainRef`, or `refs/heads/main` for a legacy project row without the field.
pub fn effective_main_ref(stored: Option<&str>) -> Result<String, WeftonError> {
    match stored {
        Some(value) => normalize_main_ref(value),
        None => Ok(LEGACY_MAIN_REF.to_owned()),
    }
}

/// Return the short branch name for a stored `mainRef` (or `"main"` for a legacy project row).
pub fn effective_branch_name(stored: Option<&str>) -> Result<String, WeftonError> {
    Ok(short_branch_name(&effective_main_ref(stored)?).to_owned())
}

/// True if `oid` is a full lowercase or uppercase 40-hex (SHA-1) or 64-hex (SHA-256) commit ID.
pub fn is_commit_oid(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64) && oid.bytes().all(|b| b.is_ascii_hexdigit())
}

/// THE ONE refusal returned everywhere when the project's main branch does not exist in Git.
pub fn missing_main_branch_error(project_id: &str, full_ref: &str) -> WeftonError {
    let branch = short_branch_name(full_ref);
    let set_main =
        wefton_foundation::next_command::PrintedCommand::wefton(&["project", "set-main-branch"])
            .arg("<name>")
            .flag("project", project_id)
            .flag("actor", "human:<name>");
    WeftonError {
        code: ErrorCode::Conflict,
        message: format!(
            "Project '{project_id}' main branch '{branch}' ({full_ref}) does not exist in the repository; set the project's main branch with: {set_main} / 專案 '{project_id}' 的主分支 '{branch}'（{full_ref}）在儲存庫中不存在；請執行：{set_main}"
        ),
        details: BTreeMap::from([
            (
                "reason".to_owned(),
                JsonValue::String("main_branch_missing".to_owned()),
            ),
            (
                "projectId".to_owned(),
                JsonValue::String(project_id.to_owned()),
            ),
            ("mainRef".to_owned(), JsonValue::String(full_ref.to_owned())),
            ("branch".to_owned(), JsonValue::String(branch.to_owned())),
        ]),
    }
}

/// Resolve a project's main branch reference and direct commit OID using the provided resolver.
pub fn resolve_project_main<F>(
    project_id: &str,
    stored_ref: Option<&str>,
    mut resolve_commit: F,
) -> Result<ResolvedMain, WeftonError>
where
    F: FnMut(&str) -> Result<Option<String>, WeftonError>,
{
    let reference = effective_main_ref(stored_ref)?;
    let branch = short_branch_name(&reference).to_owned();
    let Some(oid) = resolve_commit(&reference)? else {
        return Err(missing_main_branch_error(project_id, &reference));
    };
    if !is_commit_oid(&oid) {
        return Err(missing_main_branch_error(project_id, &reference));
    }
    Ok(ResolvedMain {
        reference,
        branch,
        oid,
    })
}

/// Resolve a project row's main branch reference and direct commit OID using the provided resolver.
pub fn resolve_project_row_main<F>(
    project: &StoredRecord,
    resolve_commit: F,
) -> Result<ResolvedMain, WeftonError>
where
    F: FnMut(&str) -> Result<Option<String>, WeftonError>,
{
    let stored = stored_main_ref(&project.fields)?;
    resolve_project_main(&project.id, stored, resolve_commit)
}

/// Where the current task report sits relative to the project's main branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkOnMain {
    /// The recorded commit is the current main tip or an ancestor of it.
    Current,
    /// The commit is on another local branch, named here, and not on current main.
    Older { branch: String },
    /// The commit is not on the current main branch.
    Absent,
}

/// THE ONE question "is this work merged": the recorded commit is in the
/// project's main branch as it stands now. `is_ancestor(a, b)` is Git's
/// `merge-base --is-ancestor a b`.
pub fn recorded_tip_on_current_main<F>(
    tip: &str,
    current_main_oid: &str,
    mut is_ancestor: F,
) -> Result<bool, WeftonError>
where
    F: FnMut(&str, &str) -> Result<bool, WeftonError>,
{
    if !is_commit_oid(tip) || !is_commit_oid(current_main_oid) {
        return Ok(false);
    }
    if tip == current_main_oid {
        return Ok(true);
    }
    is_ancestor(tip, current_main_oid)
}

/// The published stack represents this report only if its captured member
/// binding names this exact task, report revision and tip.
pub fn promoted_tip_for_report<'a>(
    task: &StoredRecord,
    batch: &'a StoredRecord,
) -> Option<&'a str> {
    fn string(value: Option<&JsonValue>) -> Option<&str> {
        match value {
            Some(JsonValue::String(s)) => Some(s.as_str()),
            _ => None,
        }
    }
    if string(task.fields.get("integratedBatch")) != Some(batch.id.as_str())
        || string(batch.fields.get("state")) != Some("promoted")
        || task.fields.get("projectId") != batch.fields.get("projectId")
    {
        return None;
    }
    let revision = task.fields.get("reportRevision")?;
    if !matches!(revision, JsonValue::Number(JsonNumber::Unsigned(n)) if *n > 0) {
        return None;
    }
    let tip = task.fields.get("tip")?;
    let JsonValue::Object(bindings) = batch.fields.get("publishingMembers")? else {
        return None;
    };
    let JsonValue::Array(binding) = bindings.get(&task.id)? else {
        return None;
    };
    let [JsonValue::String(id), saved_revision, saved_tip, _, _] = binding.as_slice() else {
        return None;
    };
    if id != &task.id || saved_revision != revision || saved_tip != tip {
        return None;
    }
    string(batch.fields.get("stackedTip")).filter(|oid| is_commit_oid(oid))
}

/// Ask about the current tip first, then about the stack that published this
/// exact report. The older branch lookup is only for display.
pub fn classify_task_landing(
    task: &StoredRecord,
    current_main_oid: &str,
    read_batch: impl FnOnce(&str) -> Result<Option<StoredRecord>, WeftonError>,
    mut is_ancestor: impl FnMut(&str, &str) -> Result<bool, WeftonError>,
    older_branch_holding: impl FnOnce(&str) -> Result<Option<String>, WeftonError>,
) -> Result<WorkOnMain, WeftonError> {
    let Some(JsonValue::String(tip)) = task.fields.get("tip") else {
        return Ok(WorkOnMain::Absent);
    };
    if !is_commit_oid(tip) {
        return Ok(WorkOnMain::Absent);
    }
    if recorded_tip_on_current_main(tip, current_main_oid, &mut is_ancestor)? {
        return Ok(WorkOnMain::Current);
    }
    let mut landed_tip = tip.as_str();
    let batch;
    if let Some(JsonValue::String(id)) = task.fields.get("integratedBatch") {
        batch = read_batch(id)?;
        if let Some(promoted) = batch
            .as_ref()
            .and_then(|row| promoted_tip_for_report(task, row))
        {
            if recorded_tip_on_current_main(promoted, current_main_oid, is_ancestor)? {
                return Ok(WorkOnMain::Current);
            }
            landed_tip = promoted;
        }
    }
    match older_branch_holding(landed_tip)? {
        Some(branch) => Ok(WorkOnMain::Older { branch }),
        None => Ok(WorkOnMain::Absent),
    }
}

/// A report still needs its own promotion receipt when Git already has its
/// tip. A previous report's receipt cannot suppress a new promotion.
pub fn report_promoted_on_current_main(
    task: &StoredRecord,
    main: &str,
    read_batch: impl FnOnce(&str) -> Result<Option<StoredRecord>, WeftonError>,
    is_ancestor: impl FnMut(&str, &str) -> Result<bool, WeftonError>,
) -> Result<bool, WeftonError> {
    let Some(JsonValue::String(id)) = task.fields.get("integratedBatch") else {
        return Ok(false);
    };
    let Some(batch) = read_batch(id)? else {
        return Ok(false);
    };
    if promoted_tip_for_report(task, &batch).is_none() {
        return Ok(false);
    }
    Ok(
        classify_task_landing(task, main, |_| Ok(Some(batch)), is_ancestor, |_| Ok(None))?
            == WorkOnMain::Current,
    )
}

/// One line when work landed on an older main branch and not on the current one.
pub fn merged_on_older_branch_line(task: &str, older_branch: &str) -> String {
    let zh = zh_branch(older_branch);
    format!(
        "Task {task} was merged into {older_branch}; promote it again onto the current main branch / 任務 {task} 已合併至{zh}；請再次推進到目前的主分支"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const OID: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn normalize_accepts_short_and_full_branch_names() {
        assert_eq!(normalize_main_ref("main").unwrap(), "refs/heads/main");
        assert_eq!(normalize_main_ref("master").unwrap(), "refs/heads/master");
        assert_eq!(
            normalize_main_ref("release/2.x").unwrap(),
            "refs/heads/release/2.x"
        );
        assert_eq!(
            normalize_main_ref("refs/heads/release/2.x").unwrap(),
            "refs/heads/release/2.x"
        );
        assert_eq!(
            normalize_main_ref("refs/heads/trunk").unwrap(),
            "refs/heads/trunk"
        );
    }

    #[test]
    fn normalize_shows_the_unambiguous_local_branch_ref() {
        for name in ["refs/team/main", "refs/tags/v1", "refs/remotes/origin/main"] {
            let full = format!("refs/heads/{name}");
            let error = normalize_main_ref(name).unwrap_err();
            assert!(error.message.contains(&full), "{}", error.message);
            assert_eq!(normalize_main_ref(&full).unwrap(), full);
        }
        assert!(
            !normalize_main_ref("refs/bad..name")
                .unwrap_err()
                .message
                .contains("refs/heads/refs/")
        );
    }

    #[test]
    fn normalize_rejects_invalid_names_and_non_branch_refs() {
        for bad in [
            "",
            " ",
            " main",
            "main ",
            "HEAD",
            "refs/tags/v1",
            "refs/remotes/origin/main",
            "refs/heads/",
            "refs/heads/HEAD",
            "-bad",
            "a..b",
            "a//b",
            "a/.hidden",
            "a/b.lock",
            "a/b/",
            "a/b.",
            "a b",
            "a~1",
            "a^1",
            "a:b",
            "a?b",
            "a*b",
            "a[b",
            "a@{0}",
            "a\\b",
            "bad\nname",
            "@",
        ] {
            let err = normalize_main_ref(bad).unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidInput, "input={bad:?}");
            assert_eq!(
                err.details.get("reason"),
                Some(&JsonValue::String("main_ref_invalid".to_owned()))
            );
        }
    }

    #[test]
    fn stored_main_ref_handles_legacy_valid_and_corrupt_values() {
        let empty = BTreeMap::new();
        assert_eq!(stored_main_ref(&empty).unwrap(), None);

        let null = BTreeMap::from([("mainRef".to_owned(), JsonValue::Null)]);
        assert_eq!(stored_main_ref(&null).unwrap(), None);

        let valid = BTreeMap::from([(
            "mainRef".to_owned(),
            JsonValue::String("refs/heads/release/2.x".to_owned()),
        )]);
        assert_eq!(
            stored_main_ref(&valid).unwrap(),
            Some("refs/heads/release/2.x")
        );

        let short_stored =
            BTreeMap::from([("mainRef".to_owned(), JsonValue::String("master".to_owned()))]);
        assert_eq!(
            stored_main_ref(&short_stored).unwrap_err().code,
            ErrorCode::IntegrityFailure
        );

        let non_string = BTreeMap::from([("mainRef".to_owned(), JsonValue::Bool(true))]);
        assert_eq!(
            stored_main_ref(&non_string).unwrap_err().code,
            ErrorCode::IntegrityFailure
        );
    }

    #[test]
    fn resolve_supports_configured_legacy_and_missing_refusal() {
        let custom = resolve_project_main("proj_1", Some("refs/heads/release/2.x"), |r| {
            assert_eq!(r, "refs/heads/release/2.x");
            Ok(Some(OID.to_owned()))
        })
        .unwrap();
        assert_eq!(custom.branch, "release/2.x");
        assert_eq!(custom.reference, "refs/heads/release/2.x");
        assert_eq!(custom.oid, OID);

        let legacy = resolve_project_main("proj_1", None, |r| {
            assert_eq!(r, "refs/heads/main");
            Ok(Some(OID.to_owned()))
        })
        .unwrap();
        assert_eq!(legacy.branch, "main");

        let err =
            resolve_project_main("proj_1", Some("refs/heads/trunk"), |_| Ok(None)).unwrap_err();
        assert_eq!(err.code, ErrorCode::Conflict);
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String("main_branch_missing".to_owned()))
        );
        assert!(err.message.contains("trunk"), "{}", err.message);
        assert!(err.message.contains("refs/heads/trunk"), "{}", err.message);
        assert!(
            err.message
                .contains("wefton project set-main-branch '<name>' --project proj_1"),
            "{}",
            err.message
        );
    }

    #[test]
    fn title_and_zh_branch_preserve_main_and_name_others() {
        assert_eq!(title_branch("main"), "Main");
        assert_eq!(title_branch("master"), "master");
        assert_eq!(title_branch("release/2.x"), "release/2.x");
        assert_eq!(zh_branch("main"), "主分支");
        assert_eq!(zh_branch("release/2.x"), "主分支 release/2.x");
    }

    #[test]
    fn recorded_tip_on_current_main_asks_git_not_history() {
        let tip = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let main = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        assert!(recorded_tip_on_current_main(tip, tip, |_, _| Ok(false)).unwrap());
        assert!(
            recorded_tip_on_current_main(tip, main, |a, b| {
                assert_eq!(a, tip);
                assert_eq!(b, main);
                Ok(true)
            })
            .unwrap()
        );
        assert!(!recorded_tip_on_current_main(tip, main, |_, _| Ok(false)).unwrap());
        assert!(!recorded_tip_on_current_main("nope", main, |_, _| Ok(true)).unwrap());
    }

    #[test]
    fn classify_names_the_older_branch_when_tip_left_current_main() {
        let tip = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let main = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let task = StoredRecord {
            id: "task_1".into(),
            version: 1,
            fields: BTreeMap::from([("tip".into(), JsonValue::String(tip.into()))]),
        };
        assert_eq!(
            classify_task_landing(&task, tip, |_| Ok(None), |_, _| Ok(false), |_| Ok(None))
                .unwrap(),
            WorkOnMain::Current
        );
        assert_eq!(
            classify_task_landing(
                &task,
                main,
                |_| Ok(None),
                |_, _| Ok(false),
                |_| Ok(Some("trunk".into()))
            )
            .unwrap(),
            WorkOnMain::Older {
                branch: "trunk".into()
            }
        );
        let line = merged_on_older_branch_line("task_1", "trunk");
        assert!(line.contains("trunk"), "{line}");
        assert!(line.contains("promote it again"), "{line}");
    }

    #[test]
    fn mainref_landing_uses_only_the_exact_promoted_report() {
        let main = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let text = |s: &str| JsonValue::String(s.into());
        let number = |n| JsonValue::Number(JsonNumber::Unsigned(n));
        let mut task = StoredRecord {
            id: "task".into(),
            version: 1,
            fields: BTreeMap::from([
                ("projectId".into(), text("project")),
                ("tip".into(), text(OID)),
                ("reportRevision".into(), number(2)),
                ("integratedBatch".into(), text("batch")),
            ]),
        };
        let mut batch = StoredRecord {
            id: "batch".into(),
            version: 1,
            fields: BTreeMap::from([
                ("projectId".into(), text("project")),
                ("state".into(), text("promoted")),
                ("stackedTip".into(), text(main)),
                (
                    "publishingMembers".into(),
                    JsonValue::Object(BTreeMap::from([(
                        task.id.clone(),
                        JsonValue::Array(vec![
                            text("task"),
                            number(2),
                            text(OID),
                            text("review"),
                            number(1),
                        ]),
                    )])),
                ),
            ]),
        };
        let classify = |task: &StoredRecord, batch: &StoredRecord| {
            classify_task_landing(
                task,
                main,
                |_| Ok(Some(batch.clone())),
                |_, _| Ok(false),
                |_| Ok(None),
            )
            .unwrap()
        };
        assert_eq!(classify(&task, &batch), WorkOnMain::Current);
        task.fields.insert("reportRevision".into(), number(3));
        assert_eq!(classify(&task, &batch), WorkOnMain::Absent);
        task.fields.insert("reportRevision".into(), number(2));
        batch.fields.insert("state".into(), text("publishing"));
        assert_eq!(classify(&task, &batch), WorkOnMain::Absent);
        task.fields.insert("tip".into(), text(main));
        assert_eq!(classify(&task, &batch), WorkOnMain::Current);
    }
}
