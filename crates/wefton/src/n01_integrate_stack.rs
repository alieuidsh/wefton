//! Resolve only three regular-file stages. Never open a checkout path.
use super::super::{Git, Repo, repo_unavailable};
use super::*;
use wefton_state_ports::store::InsertRecord;
#[path = "n01_integrate_lists.rs"]
mod lists;
type Fields = BTreeMap<String, JsonValue>;
fn text(t: &str) -> JsonValue {
    JsonValue::String(t.into())
}
fn invalid() -> WeftonError {
    refusal(
        "integrate_conflict_unsupported",
        "Conflict needs three regular-file stages.",
        "衝突必須具有三個一般檔案版本。",
    )
}
fn val<'a>(m: &'a Fields, k: &str) -> Option<&'a str> {
    if let Some(JsonValue::String(v)) = m.get(k) {
        Some(v)
    } else {
        None
    }
}
fn digest(value: &JsonValue) -> String {
    wefton_foundation::sha256_hex(wefton_storage::st_audit_log::canonical_json(value).as_bytes())
}
/// Git could not do a step: its own first line is the reason.
fn git_said(out: &wefton_execution_ports::process::GitRunOutput) -> WeftonError {
    let said = String::from_utf8_lossy(&out.stderr);
    let said: String = said
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("no reason given / 未說明原因")
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect();
    refusal(
        "stack_failed",
        &format!("Unable to stack the approved changes. What git said: {said}."),
        &format!("無法堆疊核准的變更；git 的訊息：{said}。"),
    )
}
/// Git cannot decide it from the two histories: never a guess.
fn merged_twice() -> WeftonError {
    refusal(
        "merge_base_unclear",
        "This branch and main were merged into each other more than once, or main was set back. Git has no single common state to start from.",
        "這個分支與主分支互相合併過不只一次，或主分支曾被退回；git 沒有單一的共同起點。",
    )
}
/// The conflicts in git's stage records (`<mode> <blob> <stage>\t<path>`).
fn unmerged<'a>(
    records: impl Iterator<Item = &'a [u8]>,
    commit: &str,
    batch: &StoredRecord,
) -> Result<Vec<Fields>, WeftonError> {
    let mut files = BTreeMap::<&str, BTreeMap<&str, (&str, &str)>>::new();
    for item in records {
        let (meta, path) = std::str::from_utf8(item)
            .map_err(|_| invalid())?
            .split_once('\t')
            .ok_or_else(invalid)?;
        let parts = meta.split(' ').collect::<Vec<_>>();
        let [mode, oid, stage] = parts.as_slice() else {
            return Err(invalid());
        };
        if !matches!(*mode, "100644" | "100755")
            || !super::super::is_oid(oid)
            || !matches!(*stage, "1" | "2" | "3")
            || path.is_empty()
            || files
                .entry(path)
                .or_default()
                .insert(stage, (mode, oid))
                .is_some()
        {
            return Err(invalid());
        }
    }
    let mut conflicts = Vec::new();
    for (path, stages) in files {
        if stages.len() != 3 {
            return Err(refusal(
                "integrate_conflict_unsupported",
                &format!("Conflict in {path} has no three regular-file stages to resolve."),
                &format!("{path} 的衝突沒有三個一般檔案版本可供解決。"),
            ));
        }
        let mut row = Fields::from([
            ("path".into(), text(path)),
            ("commit".into(), text(commit)),
            ("batch".into(), text(&batch.id)),
            ("snapshot".into(), text(&digest(&batch.fields["snapshot"]))),
        ]);
        for (stage, (mode, oid)) in &stages {
            row.insert(format!("stage{stage}"), text(&format!("{mode} {oid}")));
        }
        let mode = if stages["2"].0 == stages["1"].0 {
            stages["3"].0
        } else {
            stages["2"].0
        };
        row.insert("mode".into(), text(mode));
        let key = digest(&JsonValue::Object(row.clone()));
        row.insert("key".into(), text(&key));
        row.insert("id".into(), text(&format!("conflict_{}", &key[..32])));
        conflicts.push(row);
    }
    Ok(conflicts)
}
pub(super) struct Progress {
    pub conflicts: Vec<JsonValue>,
    pub commits: Vec<JsonValue>,
    pub applied: Vec<JsonValue>,
    pub choices: Fields,
    pub conflict_note: Option<String>,
}
pub(super) fn stack(
    git: &Git<'_>,
    dir: &std::path::Path,
    batch: &StoredRecord,
    bases: &[String],
    tips: &[String],
    policy: Option<&JsonValue>,
    actor: &str,
) -> Result<Progress, WeftonError> {
    let Some(JsonValue::Object(resolutions)) = batch.fields.get("resolutions") else {
        return Err(invalid());
    };
    let mut resolutions = resolutions.clone();
    let prefix = strings_field(batch, "completedCommits");
    let mut done = Vec::new();
    let mut applied: Vec<_> = strings_field(batch, "appliedResolutions")
        .iter()
        .map(|s| text(s))
        .collect();
    if applied.len() > resolutions.len() {
        return Err(invalid());
    }
    let declared = lists::declared(policy)?;
    let main_base = text_field(batch, "base")
        .filter(|oid| super::super::is_oid(oid))
        .ok_or_else(invalid)?;
    let mut prior = std::collections::BTreeSet::new();
    // What main already held when the batch was formed is not applied a
    // second time. Another member's identical commit is no part of that: both
    // histories are kept.
    let not_main = format!("^{main_base}");
    let invoke = |args: &[&str]| {
        let mut all = vec![
            "-c",
            "user.name=Wefton",
            "-c",
            "user.email=wefton@localhost",
            "-c",
            "core.hooksPath=",
        ];
        all.extend_from_slice(args);
        git.run(dir, &all)
    };
    for (base, tip) in bases.iter().zip(tips) {
        let range = format!("{base}..{tip}");
        let list = |how: &[&str]| {
            let args = [&["rev-list"], how, &[&range, &not_main]].concat();
            git.stdout(dir, &args).ok_or_else(repo_unavailable)
        };
        // Work that holds a merge has no line of commits to replay: it is
        // applied as one step. Any other work goes commit by commit.
        let whole = !list(&["--min-parents=2", "--max-count=1"])?.is_empty();
        let steps = if whole {
            tip.clone()
        } else {
            list(&["--reverse", "--topo-order"])?
        };
        let mut touched = std::collections::BTreeSet::new();
        let start = done.len();
        // A whole member of the saved prefix was verified before it was saved.
        if whole && let Some(saved) = prefix.get(start) {
            if saved != tip {
                return Err(invalid());
            }
            done.push(text(tip));
            continue;
        }
        // On resume, HEAD already includes the saved prefix. Pin the
        // parent of the entire member, excluding its own earlier commits.
        let member_parent = git
            .stdout(
                dir,
                &[
                    "rev-parse",
                    &format!("HEAD~{}", prefix.len().saturating_sub(start)),
                ],
            )
            .ok_or_else(invalid)?;
        let mut concurrent_lists = std::collections::BTreeSet::new();
        for &path in declared.iter().filter(|_| !whole) {
            if prior.contains(path) || lists::changed(git, dir, base, &member_parent, path)? {
                concurrent_lists.insert(path);
            }
        }
        for commit in steps.lines() {
            if !super::super::is_oid(commit) {
                return Err(invalid());
            }
            let mut concurrent = Vec::new();
            for &path in declared.iter().filter(|_| !whole) {
                if lists::changed(git, dir, &format!("{commit}^"), commit, path)? {
                    touched.insert(path);
                    if done.len() >= prefix.len() && concurrent_lists.contains(path) {
                        concurrent.push(lists::stages(git, dir, batch, base, commit, path)?);
                    }
                }
            }
            if let Some(saved) = prefix.get(done.len()) {
                if saved != commit {
                    return Err(invalid());
                }
                done.push(text(commit));
                continue;
            }
            let (clean, mut rows, conflict_note) = if whole {
                if !super::plan::holds(dir, git, base, &member_parent) {
                    return Err(merged_twice());
                }
                // Work that already contains the stack lands as it was reviewed.
                if super::plan::holds(dir, git, &member_parent, tip) {
                    let out = invoke(&["merge", "--ff-only", "--quiet", tip])?;
                    if out.exit_code != 0 {
                        return Err(git_said(&out));
                    }
                    done.push(text(commit));
                    continue;
                }
                let merged = super::plan::merge_tree(dir, git, base, &member_parent, tip)?
                    .ok_or_else(invalid)?;
                if !git.ok(dir, &["read-tree", &merged.tree]) {
                    return Err(invalid());
                }
                let records = merged.answer.split(|b| *b == 0).skip(1);
                let records = records.take_while(|r| !r.is_empty());
                let rows = unmerged(records, commit, batch)?;
                // A list that is neither side's own holds both changes: git's
                // text is not enough, it needs the union from the common state.
                for &path in &declared {
                    if lists::changed(git, dir, &member_parent, &merged.tree, path)?
                        && lists::changed(git, dir, tip, &merged.tree, path)?
                    {
                        let from = super::plan::parted(dir, git, &member_parent, tip)
                            .ok_or_else(merged_twice)?;
                        concurrent.push(lists::stages(git, dir, batch, &from, commit, path)?);
                        concurrent_lists.insert(path);
                    }
                }
                (merged.clean, rows, merged.merge_driver_note)
            } else {
                let out = invoke(&[
                    "cherry-pick",
                    // A commit that already sits on its parent is taken as it is.
                    "--ff",
                    "--no-gpg-sign",
                    "--keep-redundant-commits",
                    commit,
                ])?;
                let left = git.run(dir, &["ls-files", "-u", "-z"])?;
                let records = left.stdout.split(|b| *b == 0).filter(|r| !r.is_empty());
                let rows = unmerged(records, commit, batch)?;
                if out.exit_code != 0 && rows.is_empty() {
                    return Err(git_said(&out));
                }
                let note = String::from_utf8_lossy(&out.stderr)
                    .lines()
                    .find(|line| {
                        line.contains(wefton_process::git_drivers::MERGE_DRIVER_CONFLICT_MARKER)
                    })
                    .map(|line| line.trim().to_owned());
                (out.exit_code == 0, rows, note)
            };
            if clean && concurrent.is_empty() && !whole {
                done.push(text(commit));
                continue;
            }
            for evidence in concurrent {
                rows.retain(|r| r["path"] != evidence["path"]);
                rows.push(evidence);
            }
            let mut missing = Vec::new();
            let mut consumed = Vec::new();
            for row in rows {
                let key = val(&row, "key").ok_or_else(invalid)?;
                if declared.contains(&val(&row, "path").ok_or_else(invalid)?) {
                    let content = lists::list_union(git, dir, &row, policy)?
                        .ok_or_else(|| lists::hold(&row))?;
                    if let Some(JsonValue::Object(existing)) = resolutions.get(key) {
                        if val(existing, "content") != Some(&content) {
                            return Err(lists::hold(&row));
                        }
                    } else {
                        let mut choice = row.clone();
                        let raw =
                            git.input(dir, &["hash-object", "-w", "--stdin"], content.as_bytes())?;
                        choice.insert(
                            "resolvedBlob".into(),
                            text(std::str::from_utf8(&raw).map_err(|_| invalid())?.trim_end()),
                        );
                        choice.insert("content".into(), text(&content));
                        choice.insert("by".into(), text(actor));
                        resolutions.insert(key.to_owned(), JsonValue::Object(choice));
                    }
                }
                let Some(JsonValue::Object(choice)) = resolutions.get(key) else {
                    missing.push(JsonValue::Object(row));
                    continue;
                };
                let content = val(choice, "content").ok_or_else(invalid)?;
                let blob = git.input(dir, &["hash-object", "-w", "--stdin"], content.as_bytes())?;
                let oid = std::str::from_utf8(&blob)
                    .map_err(|_| invalid())?
                    .trim_end();
                if val(choice, "resolvedBlob") != Some(oid)
                    || !git.ok(
                        dir,
                        &[
                            "update-index",
                            "--add",
                            "--cacheinfo",
                            val(&row, "mode").ok_or_else(invalid)?,
                            oid,
                            val(&row, "path").ok_or_else(invalid)?,
                        ],
                    )
                {
                    return Err(invalid());
                }
                consumed.push(text(key));
            }
            if !missing.is_empty() {
                return Ok(Progress {
                    choices: resolutions,
                    conflicts: missing,
                    commits: done,
                    applied,
                    conflict_note,
                });
            }
            let head = if whole {
                // The approved tip stays the second parent, so that the single
                // commits stay in the history.
                let tree = git.stdout(dir, &["write-tree"]).ok_or_else(invalid)?;
                // The last commit of the work's own line speaks for it; when that
                // line is main, the last commit that was merged in.
                let own = list(&["--first-parent", "--no-merges", "--max-count=1"])?;
                let other = list(&["--no-merges", "--max-count=1"])?;
                let like = [&own, &other, tip].into_iter().find(|oid| !oid.is_empty());
                git.commit_like(dir, &tree, &[&member_parent, tip], like.unwrap_or(tip))?
            } else {
                let mut args = vec!["commit", "--no-gpg-sign", "--allow-empty", "--no-edit"];
                if clean {
                    args.push("--amend");
                }
                let out = invoke(&args)?;
                if out.exit_code != 0 {
                    return Err(git_said(&out));
                }
                "HEAD".to_owned()
            };
            if !git.ok(dir, &["reset", "--hard", "--quiet", &head]) {
                return Err(invalid());
            }
            done.push(text(commit));
            applied.extend(consumed);
        }
        prior.extend(touched);
        // Each replayed commit produces exactly one first-parent commit,
        // including empty picks and commits resumed from the checkpoint.
        if done.len() >= prefix.len() {
            verify_tree(
                git,
                dir,
                &member_parent,
                base,
                tip,
                &resolutions,
                &concurrent_lists,
            )?;
        }
    }
    if done.len() < prefix.len()
        || applied.len() != resolutions.len()
        || resolutions.keys().any(|key| !applied.contains(&text(key)))
    {
        return Err(invalid());
    }
    Ok(Progress {
        choices: resolutions,
        conflicts: Vec::new(),
        commits: done,
        applied,
        conflict_note: None,
    })
}
type Names = std::collections::BTreeSet<String>;
/// The check on the stack: `git merge` itself puts the reviewed tip on `parent`
/// in the scratch copy. Gives git's conflict records and the paths where the
/// stack at HEAD differs, and leaves HEAD as it was. It shares no step with the
/// calculation that built the stack.
fn merged_by_git(
    git: &Git<'_>,
    dir: &std::path::Path,
    parent: &str,
    tip: &str,
) -> Result<(Vec<Vec<u8>>, Names), WeftonError> {
    let built = git
        .stdout(dir, &["rev-parse", "HEAD"])
        .ok_or_else(invalid)?;
    let back = |oid: &str| match git.ok(dir, &["reset", "--hard", "--quiet", oid]) {
        true => Ok(()),
        false => Err(invalid()),
    };
    back(parent)?;
    let out = git.run(
        dir,
        &[
            "-c",
            "user.name=Wefton",
            "-c",
            "user.email=wefton@localhost",
            "-c",
            "core.hooksPath=",
            "-c",
            "rerere.enabled=false",
            "merge",
            "--no-ff",
            "--no-commit",
            "--quiet",
            tip,
        ],
    )?;
    let left = git.run(dir, &["ls-files", "-u", "-z"])?;
    let differs = git.run(
        dir,
        &[
            "diff",
            "--cached",
            "--no-renames",
            "--no-ext-diff",
            "--name-only",
            "-z",
            &built,
            "--",
        ],
    )?;
    back(&built)?;
    if !matches!(out.exit_code, 0 | 1)
        || (out.exit_code == 1 && left.stdout.is_empty())
        || left.exit_code != 0
        || differs.exit_code != 0
    {
        return Err(git_said(&out));
    }
    let conflicts = left.stdout.split(|b| *b == 0).filter(|r| !r.is_empty());
    let names = std::str::from_utf8(&differs.stdout).map_err(|_| invalid())?;
    Ok((
        conflicts.map(<[u8]>::to_vec).collect(),
        names.split_terminator('\0').map(str::to_owned).collect(),
    ))
}
fn verify_tree(
    git: &Git<'_>,
    dir: &std::path::Path,
    parent: &str,
    base: &str,
    tip: &str,
    resolutions: &Fields,
    concurrent_lists: &std::collections::BTreeSet<&str>,
) -> Result<(), WeftonError> {
    let mismatch = || {
        refusal(
            "stack_tree_mismatch",
            "Stack differs from approved changes.",
            "堆疊與核准的變更不符。",
        )
    };
    let diff = |a: &str, b: &str| -> Result<std::collections::BTreeSet<String>, WeftonError> {
        let out = git.run(
            dir,
            &[
                "diff",
                "--no-renames",
                "--no-ext-diff",
                "--name-only",
                "-z",
                a,
                b,
                "--",
            ],
        )?;
        if out.exit_code != 0 || (!out.stdout.is_empty() && out.stdout.last() != Some(&0)) {
            return Err(mismatch());
        }
        std::str::from_utf8(&out.stdout)
            .map_err(|_| mismatch())?
            .split_terminator('\0')
            .map(|s| Ok(s.to_owned()))
            .collect()
    };
    let approved = diff(base, tip)?;
    if let Some(path) = diff(parent, "HEAD")?.difference(&approved).next() {
        return Err(refusal(
            "stack_tree_mismatch",
            &format!(
                "Stack differs from approved changes: it would also change {path}, which the review did not show."
            ),
            &format!("堆疊與核准的變更不符：還會改動審查未顯示的 {path}。"),
        ));
    }
    let (conflicts, differs) = if super::plan::holds(dir, git, base, parent) {
        merged_by_git(git, dir, parent, tip)?
    } else {
        // Main was set back behind the pinned base: a merge would bring back what
        // main gave up. The commits were replayed one by one, and are compared
        // with the whole step.
        let step = super::plan::replay(dir, git, base, parent, tip)?.ok_or_else(mismatch)?;
        let records = step.answer.split(|b| *b == 0).skip(1);
        let records = records.take_while(|r| !r.is_empty()).map(<[u8]>::to_vec);
        (records.collect(), diff(&step.tree, "HEAD")?)
    };
    let mut allowed = std::collections::BTreeSet::new();
    for entry in &conflicts {
        let (_, path) = std::str::from_utf8(entry)
            .map_err(|_| mismatch())?
            .split_once('\t')
            .ok_or_else(mismatch)?;
        if !approved.contains(path)
            || !resolutions
                .values()
                .any(|v| matches!(v,JsonValue::Object(r) if val(r,"path")==Some(path)))
        {
            return Err(mismatch());
        }
        allowed.insert(path.to_string());
    }
    // A clean merge-tree result can itself contain duplicate lines.
    // Every concurrently edited declared list needs a verified union
    // even when Git found no textual conflict or no tree difference.
    for &path in concurrent_lists {
        if !approved.contains(path) {
            continue;
        }
        let mut verified = false;
        for value in resolutions.values() {
            if let JsonValue::Object(row) = value
                && val(row, "path") == Some(path)
                && lists::verified(git, dir, row)?
            {
                verified = true;
                break;
            }
        }
        if !verified {
            return Err(mismatch());
        }
        allowed.insert(path.to_owned());
    }
    if let Some(path) = differs.difference(&allowed).next() {
        return Err(refusal(
            "stack_tree_mismatch",
            &format!(
                "Stack differs from approved changes: {path} is not what git's own merge makes of it."
            ),
            &format!("堆疊與核准的變更不符：{path} 不是 git 自己合併的結果。"),
        ));
    }
    Ok(())
}
/// The command that helps after a stack that failed. Of several members the
/// first goes in alone; what the next one conflicts with is then in main, and
/// the plan sends it back to its worker. One member goes back at once, unless
/// the failure says nothing about its work: then it is tried again.
pub(super) fn way_out(project: &str, batch: &StoredRecord, actor: &str, error: &mut WeftonError) {
    let members = strings_field(batch, "members");
    let (Some(first), Some(main)) = (members.first(), text_field(batch, "base")) else {
        return;
    };
    let said = |key: &str| match error.details.get(key) {
        Some(JsonValue::String(said)) => said.clone(),
        _ => error.message.clone(),
    };
    let (en, zh) = (said("en"), said("zh"));
    let command = if members.len() > 1 || !error.details.contains_key("en") {
        wefton_foundation::next_command::PrintedCommand::wefton(&["review", "promote"])
            .flag("task", first)
            .flag("project", project)
            .flag("expect-main", main)
            .flag("actor", actor)
            .to_string()
    } else {
        let main_word = wefton_foundation::next_command::quote(main);
        let reason = format!(
            "{en} Bring main in and report again: `git fetch origin`, then `git merge {main_word}`; keep main's own changes, solve conflicts by hand, run the CHECKS."
        );
        wefton_foundation::next_command::PrintedCommand::wefton(&["task", "return"])
            .arg(first)
            .flag("reason", &reason)
            .flag("actor", actor)
            .to_string()
    };
    for (key, said) in [
        ("en", format!("{en} Next: `{command}`.")),
        ("zh", format!("{zh} 下一步：`{command}`。")),
        ("actor", actor.to_owned()),
        ("command", command),
    ] {
        error.details.insert(key.into(), JsonValue::String(said));
    }
}
fn binding(batch: &StoredRecord, tip: &str) -> Result<String, WeftonError> {
    Ok(digest(&JsonValue::Array(vec![
        text(tip),
        batch.fields.get("resolutions").ok_or_else(invalid)?.clone(),
        batch.fields.get("snapshot").ok_or_else(invalid)?.clone(),
    ])))
}
pub(super) fn reviewed(
    state: &dyn StatePorts,
    project: &str,
    batch: &StoredRecord,
    tip: &str,
) -> Result<bool, WeftonError> {
    let Some(JsonValue::Object(resolutions)) = batch.fields.get("resolutions") else {
        return Err(invalid());
    };
    if resolutions.is_empty() {
        return Ok(!batch.fields.contains_key("resolutionTask"));
    }
    let Some(id) = field(batch, "resolutionTask") else {
        return Ok(false);
    };
    let task = state
        .project_store(project)?
        .get("tasks", id)?
        .ok_or_else(invalid)?;
    let bound = binding(batch, tip)?;
    let Some(pass) = wefton_feature_ports::review_freshness::selected_pass(&task.fields) else {
        return Ok(false);
    };
    let reviewer = val(pass, "reviewerAgentId").ok_or_else(invalid)?;
    let (authors, resolvers) = participants(state, project, batch)?;
    let independent=authors.iter().chain(&resolvers).all(|principal|{
        matches!(principal,JsonValue::String(actor) if actor.strip_prefix("agent:").unwrap_or(actor)!=reviewer)
    });
    Ok(independent
        && field(&task, "projectId") == Some(project)
        && field(&task, "resolutionBatch") == Some(&batch.id)
        && matches!(field(&task, "state"), Some("REPORTED" | "DONE"))
        && field(&task, "tip") == Some(tip)
        && field(&task, "assignedBase") == field(batch, "base")
        && field(&task, "resolutionDigest") == Some(&bound)
        && val(pass, "resolutionDigest") == Some(&bound)
        && task.fields.get("resolutionEvidence") == batch.fields.get("resolutions")
        && task.fields.get("integrationAuthors") == Some(&JsonValue::Array(authors))
        && task.fields.get("integrationResolvers") == Some(&JsonValue::Array(resolvers))
        && wefton_feature_ports::review_freshness::compare(&task.fields, Some(tip)).state()
            == "fresh")
}

fn participants(
    state: &dyn StatePorts,
    project: &str,
    batch: &StoredRecord,
) -> Result<(Vec<JsonValue>, Vec<JsonValue>), WeftonError> {
    let store = state.project_store(project)?;
    let mut authors = Vec::new();
    let mut resolvers = Vec::new();
    let Some(JsonValue::Object(choices)) = batch.fields.get("resolutions") else {
        return Err(invalid());
    };
    for member in strings_field(batch, "members") {
        let task = store.get("tasks", &member)?.ok_or_else(invalid)?;
        authors.push(text(field(&task, "assignee").ok_or_else(invalid)?));
        let Some(JsonValue::Array(history)) = task.fields.get("integrationResolvers") else {
            return Err(invalid());
        };
        for choice in choices.values() {
            let JsonValue::Object(details) = choice else {
                return Err(invalid());
            };
            if !history.contains(&text(val(details, "by").ok_or_else(invalid)?)) {
                return Err(invalid());
            }
        }
        for actor in history {
            if !matches!(actor,JsonValue::String(id) if !id.trim().is_empty()) {
                return Err(invalid());
            }
            if !resolvers.contains(actor) {
                resolvers.push(actor.clone())
            }
        }
    }
    Ok((authors, resolvers))
}
pub(super) fn prepare_review(
    state: &dyn StatePorts,
    project: &str,
    batch: &StoredRecord,
    tip: &str,
    repo: &Repo,
    git: &Git<'_>,
) -> Result<(InsertRecord, tempfile::TempDir), WeftonError> {
    let task_mod = wefton_messages::task_lifecycle::project_mod_snapshot(state.store(), project)?;
    let id = wefton_foundation::core_ids::new_id("task")?;
    let id = wefton_foundation::core_ids::opaque_id_text(&id).to_string();
    let path = state
        .filesystem()
        .bound_data_root()?
        .join("integration-reviews");
    std::fs::create_dir_all(&path).map_err(|_| repo_unavailable())?;
    let checkout = tempfile::Builder::new()
        .prefix(&id)
        .tempdir_in(path)
        .map_err(|_| repo_unavailable())?;
    let path = checkout.path();
    // Until the checks start, only wefton writes in this folder.
    let filling = git
        .port
        .filling_folder(path)
        .map_err(|_| repo_unavailable())?;
    if !git.ok(
        path,
        &[
            "clone",
            // A full copy: it borrows nothing from the project's object store,
            // and nothing run in it can reach that store through a hard link.
            "--no-hardlinks",
            "--no-checkout",
            "--quiet",
            "--",
            repo.path.to_str().ok_or_else(invalid)?,
            ".",
        ],
    ) || !git.ok(path, &["checkout", "--detach", tip])
    {
        return Err(repo_unavailable());
    }
    drop(filling);
    let (authors, resolvers) = participants(state, project, batch)?;
    let base = field(batch, "base").ok_or_else(invalid)?;
    let hash = binding(batch, tip)?;
    let authors_first = authors.first().cloned();
    let mut fields = Fields::from([
        ("projectId".into(), text(project)),
        ("mod".into(), task_mod),
        ("state".into(), text("REPORTED")),
        (
            "reportRevision".into(),
            JsonValue::Number(JsonNumber::Unsigned(1)),
        ),
        ("integrationAuthors".into(), JsonValue::Array(authors)),
        ("integrationResolvers".into(), JsonValue::Array(resolvers)),
        ("tip".into(), text(tip)),
        ("reviews".into(), JsonValue::Array(vec![])),
        (
            "description".into(),
            text(&format!(
                "Review resolved integration {} {base}..{tip} (resolution digest {hash})",
                batch.id
            )),
        ),
        ("resolutionBatch".into(), text(&batch.id)),
        ("resolutionDigest".into(), text(&hash)),
        (
            "resolutionWorktree".into(),
            text(path.to_str().ok_or_else(invalid)?),
        ),
        (
            "resolutionEvidence".into(),
            batch.fields["resolutions"].clone(),
        ),
    ]);
    let Some(JsonValue::String(author)) = authors_first else {
        return Err(invalid());
    };
    wefton_state_ports::assignee::set_holder(&mut fields, &author, text(base), None)?;
    Ok((InsertRecord { id, fields }, checkout))
}
