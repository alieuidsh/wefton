use super::*;

/// Own-commit candidates listed per hand-over, at most.
const OWN_COMMITS_MAX: usize = 1000;
/// Own commits named one by one in a refusal, at most.
const OWN_COMMITS_SHOWN: usize = 5;

/// Refuse when the new seat holds work of its OWN: commits
/// reachable from neither the project's CONFIGURED main, nor the
/// task's recorded base, nor the carried commit. What counts as
/// "main" comes from ONE place — the resolver in
/// `project_main.rs` that task creation uses — never from the HEAD
/// of the project folder. A seat that merely stands on a newer main
/// holds none: its branch and folder are set to the carried commit
/// all the same, with a word saying so. A main that cannot be
/// resolved refuses with the cause, never a guess; own commits are
/// never orphaned.
pub(super) fn check_no_own_work(
    plan: &CarryPlan,
    ctx: &Folders,
    dest: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
    head: &str,
    carried: &str,
    new_folder: &str,
) -> Result<(), WeftonError> {
    // The head is the carried commit's ancestor, so every
    // commit the seat holds is carried work — nothing of its own —
    // and main need not be resolved, not even to refuse an
    // unresolvable one.
    if is_ancestor(dest, whose, head, carried) {
        return Ok(());
    }
    let main = match configured_main(plan) {
        Ok(main) => main,
        Err(cause) => return Err(main_unresolvable(new_folder, &cause)),
    };
    // Only objects move here, never a ref: the seat's own branch
    // is untouched until the checkout below.
    if !fetch_main_objects(dest, whose, ctx, &main.oid) {
        return Err(main_unreadable(new_folder, &main));
    }
    let mut covered: Vec<&str> = vec![main.oid.as_str()];
    let base = task_recorded_base(plan);
    if let Some(base) = base.as_deref()
        && fetch_main_objects(dest, whose, ctx, base)
    {
        covered.push(base);
    }
    let (own, capped) = commits_outside(dest, whose, head, carried, &covered);
    if own.is_empty() && !capped {
        if is_ancestor(dest, whose, head, &main.oid) {
            wefton_foundation::eprintln_clean!(
                "the new seat stands on a newer main ({}); its branch is set to the carried work, and the task's base stays where the work started / 新席位站在較新的主線上（{}）；其分支設為攜帶工作，任務基底留在工作起點",
                short_sha(&main.oid),
                short_sha(&main.oid),
            );
        } else {
            wefton_foundation::eprintln_clean!(
                "the new seat stands on the task's recorded base; its branch is set to the carried work, and the task's base stays where the work started / 新席位站在任務的記錄基底上；其分支設為攜帶工作，任務基底留在工作起點",
            );
        }
        return Ok(());
    }
    Err(own_work_refusal(
        dest,
        whose,
        new_folder,
        head,
        &own,
        capped,
        Some(&main.oid),
    ))
}

fn is_ancestor(
    dest: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
    head: &str,
    carried: &str,
) -> bool {
    git_out(
        dest,
        &[
            "merge-base".to_string(),
            "--is-ancestor".to_string(),
            head.to_string(),
            carried.to_string(),
        ],
        None,
        whose,
    )
    .is_some_and(|output| output.exit_code == 0)
}

/// The project's main line: the CONFIGURED main branch through
/// the one resolver (`project_main`, the one task creation uses),
/// never the HEAD of the project folder. Fails with the cause when
/// the project names no repository or the branch is missing.
fn configured_main(
    plan: &CarryPlan,
) -> Result<wefton_feature_ports::main_ref::ResolvedMain, WeftonError> {
    let row = plan
        .root_store
        .get("projects", plan.project)?
        .ok_or_else(|| not_found("project not found"))?;
    let repo = match row.fields.get("repo") {
        Some(JsonValue::String(repo)) if !repo.trim().is_empty() => PathBuf::from(repo),
        _ => {
            return Err(refused(
                "handover_carry_target",
                "the project names no repository / 專案未指定儲存庫".to_string(),
                "",
            ));
        }
    };
    crate::project_main::resolve_in_repo(&row, &repo)
}

/// The task's recorded base: commits reachable from it are the
/// task's own history, never the new seat's own work. Missing or
/// unreadable means no exclusion (the guard fails closed).
fn task_recorded_base(plan: &CarryPlan) -> Option<String> {
    let task = plan.store.get("tasks", plan.task_id).ok()??;
    text_field(&task, "assignedBase").filter(|base| is_commit_id(base))
}

/// The refusal when the project's main cannot be resolved: the
/// cause, never a guess about the seat's commits.
fn main_unresolvable(new_folder: &str, cause: &WeftonError) -> WeftonError {
    let cause = cause
        .message
        .lines()
        .next()
        .unwrap_or("unknown")
        .to_string();
    refused(
        "handover_carry_target",
        format!(
            "hand-over cannot set the new seat's branch in {new_folder}: the project's main cannot be resolved, so its own commits cannot be told from the main line ({cause}) — fix it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法設定新席位在 {new_folder} 的分支：專案主線無法解析，無法分辨其自有提交（{cause}）——修好後重跑同一移交，或加 --without-work 不攜帶工作繼續",
        ),
        new_folder,
    )
}

/// The refusal when the resolved main's objects cannot be read
/// into the new seat's folder: unclassifiable, never a guess.
fn main_unreadable(
    new_folder: &str,
    main: &wefton_feature_ports::main_ref::ResolvedMain,
) -> WeftonError {
    refused(
        "handover_carry_target",
        format!(
            "hand-over cannot set the new seat's branch in {new_folder}: the project's main ({} {}) cannot be read there, so its own commits cannot be told from the main line — fix it and run the same hand-over again, or add --without-work to proceed without the work / 移交無法設定新席位在 {new_folder} 的分支：專案主線（{} {}）無法在該處讀取，無法分辨其自有提交——修好後重跑同一移交，或加 --without-work 不攜帶工作繼續",
            main.branch,
            short_sha(&main.oid),
            main.branch,
            short_sha(&main.oid),
        ),
        new_folder,
    )
}

/// Fetch the main head's objects into the new seat's store, so the
/// own-work list below can tell mainline commits from the seat's own.
/// Objects only, like the old work's fetch; never a ref.
fn fetch_main_objects(
    dest: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
    ctx: &Folders,
    main: &str,
) -> bool {
    let Some(repo) = ctx.repo.to_str() else {
        return false;
    };
    if repo.is_empty() {
        return false;
    }
    let argv: Vec<String> = ["fetch", "--quiet", "--no-tags", repo, main]
        .iter()
        .map(|arg| (*arg).to_owned())
        .collect();
    match git_out(dest, &argv, None, whose) {
        Some(output) if output.exit_code == 0 => {}
        _ => return false,
    }
    git_run(
        dest,
        &["cat-file", "-e", &format!("{main}^{{commit}}")],
        whose,
    )
    .is_some()
}

/// Commits the seat's head holds outside the carried work and
/// outside every covered line (the configured main, the task's
/// recorded base). Capped; `true` means there may be more.
fn commits_outside(
    dest: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
    head: &str,
    carried: &str,
    covered: &[&str],
) -> (Vec<String>, bool) {
    let mut args = vec![
        "rev-list".to_string(),
        format!("--max-count={}", OWN_COMMITS_MAX + 1),
        head.to_string(),
        "--not".to_string(),
        carried.to_string(),
    ];
    for line in covered {
        args.push((*line).to_string());
    }
    args.push("--".to_string());
    let Some(output) = git_out(dest, &args, None, whose).filter(|o| o.exit_code == 0) else {
        return (vec![head.to_string()], true);
    };
    let mut outside: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| is_commit_id(line))
        .map(str::to_string)
        .collect();
    let capped = outside.len() > OWN_COMMITS_MAX;
    outside.truncate(OWN_COMMITS_MAX);
    (outside, capped)
}

/// The refusal for a seat with work of its own: what it is (up to five
/// commits, then the number) and the way back — keep the commits
/// aside, move the branch back to the main line, re-run.
fn own_work_refusal(
    dest: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
    new_folder: &str,
    head: &str,
    own: &[String],
    capped: bool,
    main: Option<&str>,
) -> WeftonError {
    let mut names: Vec<String> = Vec::new();
    for sha in own.iter().take(OWN_COMMITS_SHOWN) {
        let subject = git_text(dest, &["log", "-1", "--format=%s", sha], whose)
            .map(|subject| subject.split_whitespace().collect::<Vec<_>>().join(" "))
            .map(|subject| subject.chars().take(60).collect::<String>())
            .filter(|subject| !subject.trim().is_empty());
        match subject {
            Some(subject) => names.push(format!("{} {subject}", short_sha(sha))),
            None => names.push(short_sha(sha).to_string()),
        }
    }
    let mut what = names.join(", ");
    let more = own.len().saturating_sub(names.len());
    if capped {
        what.push_str(&format!(
            " and more (over {OWN_COMMITS_MAX} outside the carried work)"
        ));
    } else if more > 0 {
        what.push_str(&format!(" and {more} more"));
    }
    if what.trim().is_empty() {
        what = short_sha(head).to_string();
    }
    let command_folder = wefton_foundation::next_command::quote(new_folder);
    let (back_en, back_zh) = match main {
        Some(main) if !wefton_foundation::next_command::ends_in_line_break(new_folder) => (
            format!(
                "keep the commits with `git -C {command_folder} branch kept-work`; after it succeeds, return to main with `git -C {command_folder} checkout --detach --no-overwrite-ignore {}` and run the same hand-over again; if kept-work exists, choose another branch name",
                main
            ),
            format!(
                "請以 `git -C {command_folder} branch kept-work` 留存它們；成功後以 `git -C {command_folder} checkout --detach --no-overwrite-ignore {}` 回到主線並重跑同一移交；若 kept-work 已存在，請換一個分支名稱",
                main
            ),
        ),
        _ => (
            "keep the commits and all files safe, return to the project's main and run the same hand-over again".to_string(),
            "請保留提交和所有檔案，回到專案主線後重跑同一移交".to_string(),
        ),
    };
    refused(
        "handover_carry_target",
        format!(
            "hand-over cannot set the new seat's branch in {new_folder}: its own commits would be orphaned ({what}) — {back_en}, or add --without-work to proceed without the work / 移交無法設定新席位在 {new_folder} 的分支：其自有提交將成孤兒（{what}）——{back_zh}，或加 --without-work 不攜帶工作繼續",
        ),
        new_folder,
    )
}

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::*;

    /// The project repo of a `clones()` fixture, for own-work checks.
    fn project_ctx(root: &tempfile::TempDir) -> Folders {
        Folders {
            verified: None,
            repo: root.path().join("repo"),
        }
    }

    /// A carry plan over fake stores: the project row names the
    /// fixture repo, the task row carries the recorded base.
    fn own_work_plan<'a>(
        store: &'a wefton_testkit::store::FakeStore,
        root_store: &'a wefton_testkit::store::FakeStore,
        repo: &Path,
        base: &str,
    ) -> CarryPlan<'a> {
        use wefton_state_ports::store::InsertRecord;
        root_store
            .insert(
                "projects",
                &InsertRecord {
                    id: "project_test".into(),
                    fields: BTreeMap::from([(
                        "repo".to_string(),
                        JsonValue::String(repo.to_str().unwrap().to_string()),
                    )]),
                },
            )
            .unwrap();
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "task_test".into(),
                    fields: BTreeMap::from([(
                        "assignedBase".to_string(),
                        JsonValue::String(base.to_string()),
                    )]),
                },
            )
            .unwrap();
        CarryPlan {
            store,
            root_store,
            project: "project_test",
            task_id: "task_test",
            seat: "w-new",
            without_work: false,
        }
    }

    #[test]
    fn newer_main_is_not_own_work_but_an_own_commit_is() {
        let (root, _old, new, base) = clones();
        let repo = root.path().join("repo");
        let ctx = project_ctx(&root);
        let store = wefton_testkit::store::FakeStore::new();
        let root_store = wefton_testkit::store::FakeStore::new();
        let plan = own_work_plan(&store, &root_store, &repo, &base);
        // The project's main advances twice past the base.
        std::fs::write(repo.join("elsewhere.txt"), "new main\n").unwrap();
        said(&repo, &["add", "elsewhere.txt"]);
        said(&repo, &["commit", "-qm", "main one"]);
        std::fs::write(repo.join("more.txt"), "main two\n").unwrap();
        said(&repo, &["add", "more.txt"]);
        said(&repo, &["commit", "-qm", "main two"]);
        let main = said(&repo, &["rev-parse", "HEAD"]);
        assert_eq!(configured_main(&plan).unwrap().oid, main);
        // A fresh seat stands on the new main: no own work. The fetch
        // names the project path outright, like the carry's own fetch:
        // the sandbox binds only paths on the command line.
        let repo_str = repo.to_str().unwrap().to_string();
        said(&new, &["fetch", "-q", repo_str.as_str(), "HEAD"]);
        said(&new, &["checkout", "-q", "-B", "main", "FETCH_HEAD"]);
        let head = said(&new, &["rev-parse", "HEAD"]);
        assert_eq!(head, main);
        let whose = ctx.whose(&new);
        check_no_own_work(&plan, &ctx, &new, &whose, &head, &base, "new").expect("main is not own");
        // One own commit on top: refused, naming it and the way back.
        std::fs::write(new.join("mine.txt"), "mine\n").unwrap();
        said(&new, &["add", "mine.txt"]);
        said(&new, &["commit", "-qm", "my own work"]);
        let own_head = said(&new, &["rev-parse", "HEAD"]);
        let refused = check_no_own_work(&plan, &ctx, &new, &whose, &own_head, &base, "new")
            .expect_err("own commits refuse");
        assert!(
            refused.message.contains("my own work"),
            "names the own commit: {}",
            refused.message
        );
        assert!(
            refused.message.contains("branch kept-work")
                && refused
                    .message
                    .contains("checkout --detach --no-overwrite-ignore"),
            "the way back: {}",
            refused.message
        );
    }

    #[test]
    fn own_commit_on_a_stale_seat_still_refuses() {
        let (root, _old, new, base) = clones();
        let repo = root.path().join("repo");
        let ctx = project_ctx(&root);
        let store = wefton_testkit::store::FakeStore::new();
        let root_store = wefton_testkit::store::FakeStore::new();
        let plan = own_work_plan(&store, &root_store, &repo, &base);
        std::fs::write(repo.join("elsewhere.txt"), "new main\n").unwrap();
        said(&repo, &["add", "elsewhere.txt"]);
        said(&repo, &["commit", "-qm", "main one"]);
        // The seat never fetched: its own commit is outside main and
        // outside the carried work alike.
        std::fs::write(new.join("mine.txt"), "mine\n").unwrap();
        said(&new, &["add", "mine.txt"]);
        said(&new, &["commit", "-qm", "stale own work"]);
        let own_head = said(&new, &["rev-parse", "HEAD"]);
        let whose = ctx.whose(&new);
        let refused = check_no_own_work(&plan, &ctx, &new, &whose, &own_head, &base, "new")
            .expect_err("stale own commits refuse");
        assert!(
            refused.message.contains("stale own work"),
            "names the own commit: {}",
            refused.message
        );
        // Without the own commit the stale seat proceeds.
        said(&new, &["checkout", "-q", base.as_str()]);
        check_no_own_work(&plan, &ctx, &new, &whose, &base, &base, "new")
            .expect("stale clean proceeds");
    }

    #[test]
    fn a_stale_project_head_is_not_the_main_line() {
        let (root, _old, new, base) = clones();
        let repo = root.path().join("repo");
        let ctx = project_ctx(&root);
        let store = wefton_testkit::store::FakeStore::new();
        let root_store = wefton_testkit::store::FakeStore::new();
        let plan = own_work_plan(&store, &root_store, &repo, &base);
        // The configured main advances, but the project folder's HEAD
        // stays behind (detached at the old base).
        std::fs::write(repo.join("elsewhere.txt"), "new main\n").unwrap();
        said(&repo, &["add", "elsewhere.txt"]);
        said(&repo, &["commit", "-qm", "main one"]);
        let main = said(&repo, &["rev-parse", "main"]);
        said(&repo, &["checkout", "-q", "--detach", base.as_str()]);
        assert_eq!(said(&repo, &["rev-parse", "HEAD"]), base);
        assert_eq!(configured_main(&plan).unwrap().oid, main);
        // A seat on the configured main proceeds, not refused.
        let repo_str = repo.to_str().unwrap().to_string();
        said(&new, &["fetch", "-q", repo_str.as_str(), "main"]);
        said(&new, &["checkout", "-q", "-B", "main", "FETCH_HEAD"]);
        let whose = ctx.whose(&new);
        check_no_own_work(&plan, &ctx, &new, &whose, &main, &base, "new")
            .expect("configured main is not own work");
    }

    #[test]
    fn a_feature_project_head_does_not_cover_private_commits() {
        let (root, _old, new, base) = clones();
        let repo = root.path().join("repo");
        let ctx = project_ctx(&root);
        let store = wefton_testkit::store::FakeStore::new();
        let root_store = wefton_testkit::store::FakeStore::new();
        let plan = own_work_plan(&store, &root_store, &repo, &base);
        // The seat's private commit, also present on a feature branch
        // the project folder has checked out.
        std::fs::write(new.join("mine.txt"), "mine\n").unwrap();
        said(&new, &["add", "mine.txt"]);
        said(&new, &["commit", "-qm", "private work"]);
        let private = said(&new, &["rev-parse", "HEAD"]);
        let new_str = new.to_str().unwrap().to_string();
        said(
            &repo,
            &["fetch", "-q", new_str.as_str(), "HEAD:refs/heads/feature"],
        );
        said(&repo, &["checkout", "-q", "feature"]);
        assert_eq!(said(&repo, &["rev-parse", "HEAD"]), private);
        // The configured main is still the base: the private commit
        // is own work and refuses, never covered by the feature HEAD.
        assert_eq!(configured_main(&plan).unwrap().oid, base);
        let whose = ctx.whose(&new);
        let refused = check_no_own_work(&plan, &ctx, &new, &whose, &private, &base, "new")
            .expect_err("private commits refuse");
        assert!(
            refused.message.contains("private work"),
            "names the own commit: {}",
            refused.message
        );
    }

    #[test]
    fn the_recorded_base_covers_work_off_the_main_line() {
        let (root, _old, new, base) = clones();
        let repo = root.path().join("repo");
        let ctx = project_ctx(&root);
        // The task's base is a side commit the main line never held.
        std::fs::write(new.join("side.txt"), "side\n").unwrap();
        said(&new, &["add", "side.txt"]);
        said(&new, &["commit", "-qm", "side work"]);
        let side = said(&new, &["rev-parse", "HEAD"]);
        let store = wefton_testkit::store::FakeStore::new();
        let root_store = wefton_testkit::store::FakeStore::new();
        let plan = own_work_plan(&store, &root_store, &repo, &side);
        let whose = ctx.whose(&new);
        // The seat stands exactly on the recorded base: not own work,
        // even though the carried commit lies elsewhere.
        check_no_own_work(&plan, &ctx, &new, &whose, &side, &base, "new")
            .expect("the recorded base is not own work");
    }
}
