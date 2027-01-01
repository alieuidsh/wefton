use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

fn invalid(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.into(),
        details: Default::default(),
    }
}

/// One line of `text`, capped: diagnostics stay on one line in errors.
fn one_line(text: &str, cap: usize) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(cap)
        .collect()
}

fn repo_git_error(error: WeftonError, needs_repo: &str) -> WeftonError {
    // A boundary refusal (missing bubblewrap, or a worktree whose git folder
    // stands outside the sandbox) arrives as the message itself; keep it whole
    // instead of claiming the folder is not a repository or chopping it short.
    if error.message.starts_with("cannot run git in") {
        return invalid(&error.message);
    }
    if let Some(wefton_foundation::core_error::JsonValue::String(reason)) =
        error.details.get("reason")
        && reason.contains("open the repository that holds it")
    {
        return invalid(&one_line(reason, 300));
    }
    invalid(&format!("{needs_repo}; {}", one_line(&error.message, 300)))
}

// gitrepo-reviewed: repo
pub(crate) fn repo(cwd: &Path) -> Result<String, WeftonError> {
    // A value that is not text is skipped; `env::vars` would panic on it.
    let env = std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(key, _)| !key.to_ascii_uppercase().starts_with("GIT_"))
        .collect();
    let needs_repo = || {
        wefton_cli::ui_text::pick(
            "project open requires a Git repository; go to your project folder, or run `git init` and commit once, or pass --repo <path>",
            "project open 需要 Git 儲存庫；請進入專案資料夾，或執行 `git init` 並 commit 一次，或指定 --repo <路徑>",
        )
    };
    // The person's own folder, before any project record exists: a linked
    // worktree resolves through its own pointer here, once.
    let whose = wefton_foundation::git_repo::GitRepo::person_argument(cwd);
    let output = wefton_process::worktree_git::run_git_output(
        cwd,
        &["rev-parse".into(), "--show-toplevel".into()],
        &env,
        None,
        &whose,
    )
    .map_err(|error| repo_git_error(error, needs_repo()))?;
    if output.exit_code != 0 {
        if wefton_process::worktree_git::run_git_output(
            cwd,
            &["rev-parse".into(), "--is-inside-work-tree".into()],
            &env,
            None,
            &whose,
        )
        .is_ok_and(|probe| probe.exit_code == 0 && probe.stdout.trim_ascii() == b"false")
        {
            return Err(crate::project_main::worktree_required(cwd));
        }
        let said = one_line(&String::from_utf8_lossy(&output.stderr), 200);
        let message = if said.is_empty() {
            needs_repo().to_owned()
        } else {
            format!("{}; underlying error: {said}", needs_repo())
        };
        return Err(invalid(&message));
    }
    let value = String::from_utf8(output.stdout).map_err(|_| {
        invalid(wefton_cli::ui_text::pick(
            "repository path is not UTF-8",
            "儲存庫路徑不是 UTF-8",
        ))
    })?;
    let raw = value.trim_end_matches(['\r', '\n']);
    let canonical = std::fs::canonicalize(raw).unwrap_or_else(|_| PathBuf::from(raw));
    Ok(strip_verbatim(&canonical))
}

fn strip_verbatim(path: &Path) -> String {
    let text = path.to_string_lossy().into_owned();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = text.strip_prefix(r"\\?\")
        && rest.as_bytes().get(1) == Some(&b':')
    {
        return rest.to_owned();
    }
    text
}

pub(crate) fn name(repo: &str) -> Result<String, WeftonError> {
    // A literal "." or ".." has no file name until it is resolved.
    let path = Path::new(repo);
    let resolved = if path.file_name().is_none() {
        path.canonicalize().ok()
    } else {
        None
    };
    let name = resolved
        .as_deref()
        .unwrap_or(path)
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| {
            invalid(wefton_cli::ui_text::pick(
                "repository name unavailable",
                "無法取得儲存庫名稱",
            ))
        })?;
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    Ok(if name.trim_matches('-').is_empty() {
        "project".into()
    } else {
        name
    })
}

pub(crate) fn directory(
    data: &Path,
    id: &str,
    kind: &str,
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<PathBuf, WeftonError> {
    let boundary = super::n01_project::pin_directory(filesystem, data)?;
    for relative in [PathBuf::from(kind), PathBuf::from(kind).join(id)] {
        if boundary.stat(&relative)?.is_none() {
            boundary.create_private_directory(&relative)?;
        }
    }
    boundary.close()?;
    Ok(data.join(kind).join(id))
}

pub(crate) fn existing_for_repo(
    state: &dyn wefton_state_ports::store::StatePorts,
    store: &wefton_projects::project_store::ProjectStore,
    repo: &str,
) -> Result<Option<wefton_feature_ports::projects::ProjectRecord>, WeftonError> {
    let canonical = |path: &str| {
        let absolute = std::path::absolute(path).unwrap_or_else(|_| PathBuf::from(path));
        absolute.canonicalize().unwrap_or_else(|_| {
            // A moved checkout has no real path. Its parent can still resolve,
            // including when the caller used a relative path to the old folder.
            if let Some(name) = absolute.file_name()
                && let Some(parent) = absolute.parent()
                && let Ok(parent) = parent.canonicalize()
            {
                return parent.join(name);
            }
            absolute
        })
    };
    let wanted = canonical(repo);
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::Bounded;
    let matches = |row: &wefton_state_ports::store::StoredRecord| {
        matches!(
            row.fields.get("repo"),
            Some(JsonValue::String(known)) if known == repo || canonical(known) == wanted
        )
    };
    let Bounded::Complete(mut rows) = state.store().list_bounded("projects", &matches, 64, 4096)?
    else {
        return Err(invalid(wefton_cli::ui_text::pick(
            "project lookup limit reached; inspect projects with wefton status",
            "已達專案查找上限；請以 wefton status 查看專案",
        )));
    };
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    if let [first, second, ..] = &rows[..] {
        return Err(invalid(&format!(
            "Projects '{}' and '{}' both point to '{repo}'. Use `wefton project move` to relink the moved project before reopening. / 專案 '{}' 和 '{}' 都指向 '{repo}'，請先用 `wefton project move` 重新連結已搬移的專案。",
            first.id, second.id, first.id, second.id
        )));
    }
    if let Some(row) = rows.first() {
        return wefton_projects::project_store::get_project(store, &row.id).map(Some);
    }
    Ok(None)
}

#[derive(Default)]
pub(crate) struct ReusePaths {
    pub worktree: Option<String>,
    pub evidence_dir: Option<String>,
    pub warnings: Vec<&'static str>,
}

pub(crate) fn reuse_paths(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
) -> Result<ReusePaths, WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    let row = state.store().get("projects", project_id)?;
    let field = |key: &str| match row.as_ref().and_then(|row| row.fields.get(key)) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.clone()),
        _ => None,
    };
    let worktree = field("worktree");
    let evidence_dir = field("evidenceDir");
    let mut warnings = Vec::new();
    if worktree
        .as_ref()
        .is_some_and(|path| !Path::new(path).is_dir())
    {
        warnings.push("worktree_missing");
    }
    if evidence_dir
        .as_ref()
        .is_some_and(|path| !Path::new(path).is_dir())
    {
        warnings.push("evidence_dir_missing");
    }
    Ok(ReusePaths {
        worktree,
        evidence_dir,
        warnings,
    })
}

pub(crate) fn audit_reopen(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &wefton_feature_ports::projects::ProjectRecord,
    actor: &str,
    renewal: Option<&super::n01_project::GitFolderRenewal>,
) -> Result<(), WeftonError> {
    let event = reopen_event(project, actor, renewal, None, None)?;
    state.audit().append(&event, &mut |_| {})?;
    Ok(())
}

pub(crate) fn reopen_event(
    project: &wefton_feature_ports::projects::ProjectRecord,
    actor: &str,
    renewal: Option<&super::n01_project::GitFolderRenewal>,
    outbox_key: Option<&str>,
    notice: Option<&str>,
) -> Result<wefton_state_ports::audit::SanitizedAuditEvent, WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    let mut fields = [
        ("name".into(), JsonValue::String(project.name.clone())),
        ("gate".into(), JsonValue::String("B12".into())),
        ("actor".into(), JsonValue::String(actor.into())),
    ]
    .into_iter()
    .collect::<std::collections::BTreeMap<String, JsonValue>>();
    // A renewed folder records its old and new identity on the same line.
    if let Some(renewal) = renewal {
        fields.insert("gitFolderBefore".into(), renewal.old.json());
        fields.insert("gitFolderAfter".into(), renewal.new.json());
    }
    if let Some(notice) = notice {
        fields.insert("gitFolderNotice".into(), JsonValue::String(notice.into()));
    }
    if let Some(key) = outbox_key {
        fields.insert("outboxKey".into(), JsonValue::String(key.into()));
    }
    let data = JsonValue::Object(fields);
    let scope = JsonValue::String(format!("project:{}", project.id));
    wefton_state_ports::audit::sanitize_audit_event(
        actor,
        "project.open",
        &scope,
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_repo_and_name_from_nested_directory() {
        let root = tempfile::tempdir().unwrap();
        let repository = root.path().join("my repo");
        std::fs::create_dir(&repository).unwrap();
        assert!(
            wefton_testkit::git::command()
                .args(["init", "-q"])
                .current_dir(&repository)
                .status()
                .unwrap()
                .success()
        );
        let nested = repository.join("nested");
        std::fs::create_dir(&nested).unwrap();
        let actual = repo(&nested).unwrap();
        assert_eq!(
            Path::new(&actual),
            Path::new(&strip_verbatim(&repository.canonicalize().unwrap()))
        );
        assert_eq!(name(&actual).unwrap(), "my-repo");
    }

    #[test]
    fn default_name_keeps_chinese_folder_names() {
        let root = tempfile::tempdir().unwrap();
        let repository = root.path().join("我的 專案 one");
        std::fs::create_dir(&repository).unwrap();
        let actual = repository.to_str().unwrap();
        assert_eq!(name(actual).unwrap(), "我的-專案-one");
    }

    #[test]
    fn outside_repository_is_refused() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(repo(root.path()).unwrap_err().code, ErrorCode::InvalidInput);
    }

    #[test]
    fn repo_git_error_preserves_untruncated_bubblewrap_refusal() {
        let refusal = "cannot run git in /home/person/workspace/project: bubblewrap is missing or cannot start a sandbox on this machine, so this repository command is refused; install the bubblewrap package (`sudo apt update && sudo apt install bubblewrap`), or on Ubuntu 24.04+ where AppArmor denies user namespaces allow bwrap with a persistent AppArmor profile, then rerun `wefton setup` / 無法在 /home/person/workspace/project 執行 git：這台機器缺少 bubblewrap 或無法啟動沙盒，因此拒絕執行這個儲存庫指令；請安裝 bubblewrap 套件（`sudo apt update && sudo apt install bubblewrap`），或在 AppArmor 阻擋使用者命名空間的 Ubuntu 24.04 以上版本為 bwrap 設定永久 AppArmor 設定檔，然後重新執行 `wefton setup`";
        let error = WeftonError {
            code: ErrorCode::IoError,
            message: refusal.into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String("git rev-parse failed".into()),
            )]
            .into_iter()
            .collect(),
        };
        let shown = repo_git_error(error, "project open requires a Git repository");
        assert!(
            !shown.message.contains("requires a Git repository"),
            "{}",
            shown.message
        );
        for text in [
            "cannot run git in",
            "bubblewrap",
            "sudo apt update && sudo apt install bubblewrap",
            "AppArmor",
            "wefton setup",
            "重新執行 `wefton setup`",
        ] {
            assert!(shown.message.contains(text), "{text}: {}", shown.message);
        }
    }
}
