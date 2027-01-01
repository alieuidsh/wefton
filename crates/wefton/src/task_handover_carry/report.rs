use super::*;

/// How many commits the new seat's branch gained: the carried
/// commit's history past its previous head. `None` when git cannot
/// say (the record still finishes; the word omits the number).
fn carried_count(plan: &CarryPlan, found: &Pending) -> Option<u64> {
    let carried = found.carried.as_deref()?;
    let ctx = Folders::new(plan).ok()?;
    let dest = Path::new(&found.new_folder);
    let whose = ctx.whose(dest);
    let range = match found.prev_head.as_deref() {
        Some(prev) if prev != carried => format!("{prev}..{carried}"),
        _ => carried.to_string(),
    };
    git_text(dest, &["rev-list", "--count", &range], &whose)?
        .parse::<u64>()
        .ok()
}

pub(super) fn final_carried(plan: &CarryPlan, found: &Pending) -> Result<JsonValue, WeftonError> {
    let strings =
        |names: &[String]| JsonValue::Array(names.iter().cloned().map(JsonValue::String).collect());
    let maybe = |sha: &Option<String>| match sha {
        Some(sha) => JsonValue::String(sha.clone()),
        None => JsonValue::Null,
    };
    Ok(JsonValue::Object(BTreeMap::from([
        (
            "state".to_string(),
            JsonValue::String("carried".to_string()),
        ),
        ("from".to_string(), JsonValue::String(found.from.clone())),
        ("to".to_string(), JsonValue::String(plan.seat.to_string())),
        (
            "oldFolder".to_string(),
            JsonValue::String(found.old_folder.clone()),
        ),
        (
            "newFolder".to_string(),
            JsonValue::String(found.new_folder.clone()),
        ),
        (
            "branch".to_string(),
            JsonValue::String(found.branch.clone()),
        ),
        ("carried".to_string(), maybe(&found.carried)),
        ("unfinished".to_string(), maybe(&found.unfinished)),
        ("prevHead".to_string(), maybe(&found.prev_head)),
        ("oldHead".to_string(), maybe(&found.old_head)),
        (
            "commits".to_string(),
            carried_count(plan, found)
                .map(|n| JsonValue::Number(JsonNumber::Unsigned(n)))
                .unwrap_or(JsonValue::Null),
        ),
        (
            "uncommittedFiles".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(found.files as u64)),
        ),
        (
            "skipped".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(found.skipped as u64)),
        ),
        ("ignoredNames".to_string(), strings(&found.ignored_names)),
        (
            "ignoredTotal".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(found.ignored_total as u64)),
        ),
        (
            "ignoredCapped".to_string(),
            JsonValue::Bool(found.ignored_capped),
        ),
        ("secretNames".to_string(), strings(&found.secret_names)),
        (
            "secretTotal".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(found.secret_total as u64)),
        ),
        (
            "stateNote".to_string(),
            JsonValue::String(found.state_note.clone()),
        ),
        (
            "at".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(now_secs())),
        ),
    ])))
}

pub(super) fn final_carried_from_pending(
    plan: &CarryPlan,
    found: &Pending,
) -> Result<JsonValue, WeftonError> {
    final_carried(plan, found)
}

pub(super) fn final_none_from_pending(plan: &CarryPlan, found: &Pending) -> JsonValue {
    let strings =
        |names: &[String]| JsonValue::Array(names.iter().cloned().map(JsonValue::String).collect());
    let old_head = match &found.old_head {
        Some(sha) => JsonValue::String(sha.clone()),
        None => JsonValue::Null,
    };
    JsonValue::Object(BTreeMap::from([
        ("state".to_string(), JsonValue::String("none".to_string())),
        ("from".to_string(), JsonValue::String(found.from.clone())),
        ("to".to_string(), JsonValue::String(plan.seat.to_string())),
        (
            "oldFolder".to_string(),
            JsonValue::String(found.old_folder.clone()),
        ),
        (
            "newFolder".to_string(),
            JsonValue::String(found.new_folder.clone()),
        ),
        ("oldHead".to_string(), old_head),
        ("word".to_string(), JsonValue::String(found.word.clone())),
        ("ignoredNames".to_string(), strings(&found.ignored_names)),
        (
            "ignoredTotal".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(found.ignored_total as u64)),
        ),
        (
            "ignoredCapped".to_string(),
            JsonValue::Bool(found.ignored_capped),
        ),
        ("secretNames".to_string(), strings(&found.secret_names)),
        (
            "secretTotal".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(found.secret_total as u64)),
        ),
        (
            "stateNote".to_string(),
            JsonValue::String(found.state_note.clone()),
        ),
        (
            "at".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(now_secs())),
        ),
    ]))
}

pub(super) struct SkippedSummary {
    folder: String,
    work: Option<OldWork>,
}

impl SkippedSummary {
    fn describe(&self) -> String {
        match &self.work {
            Some(work) => {
                let mut parts = Vec::new();
                if work.head.is_some() {
                    parts.push("committed work".to_string());
                }
                if work.uncommitted_files() > 0 {
                    parts.push(format!("{} uncommitted file(s)", work.uncommitted_files()));
                }
                if !work.secrets.is_empty() {
                    parts.push(format!("{} secret-looking file(s)", work.secrets.len()));
                }
                if work.ignored_total > 0 {
                    parts.push(format!("{} ignored file(s)", work.ignored_total));
                }
                if parts.is_empty() {
                    parts.push("unknown work".to_string());
                }
                format!("{} in {}", parts.join(" + "), self.folder)
            }
            None => format!("unknown work in {}", self.folder),
        }
    }
}

/// Best-effort look at the old seat for the skip record. Never fails,
/// never touches a live folder.
pub(super) fn inspect_old_work(plan: &CarryPlan, old: &str) -> SkippedSummary {
    let folder = seat_folder(plan, old).unwrap_or_else(|| "-".to_string());
    let mut summary = SkippedSummary {
        folder: folder.clone(),
        work: None,
    };
    if old.trim().is_empty() || seat_occupied(plan.store, plan.project, plan.task_id, old) {
        return summary;
    }
    let ctx = match Folders::new(plan) {
        Ok(ctx) => ctx,
        Err(_) => return summary,
    };
    if let Ok(work) = read_old_work(&ctx, old, &folder) {
        summary.work = Some(work);
    }
    summary
}

/// The hand-over's word for a finished carry: whose work is in the
/// branch, how many commits, and what stayed behind, named.
pub(super) fn print_carried(plan: &CarryPlan, found: &Pending) -> Result<(), WeftonError> {
    let count = carried_count(plan, found);
    let commits = match count {
        Some(n) => format!("{n} commit(s)"),
        None => "its commits".to_string(),
    };
    let unfinished = match &found.unfinished {
        Some(_) => format!(", the last one unfinished work of {}", found.from),
        None => String::new(),
    };
    let mut en = format!(
        "Work of {} is in your branch: {commits}{unfinished} ({})",
        found.from,
        short_sha(found.carried.as_deref().unwrap_or("?")),
    );
    let mut zh = format!(
        "舊席位 {} 的工作已在你的分支：{commits}{unfinished}（{}）",
        found.from,
        short_sha(found.carried.as_deref().unwrap_or("?")),
    );
    en.push_str(&format!(
        ". This work is UNPROVEN — inspect it (git log, git show) before building on it. The old folder {} stays as it was",
        found.old_folder,
    ));
    zh.push_str(&format!(
        "。這些工作未經驗證——接續前請先檢查（git log、git show）。舊資料夾 {} 原處未動",
        found.old_folder,
    ));
    if found.skipped > 0 {
        en.push_str(&format!(
            " ({} file(s) skipped: links or special files)",
            found.skipped
        ));
        zh.push_str(&format!("（{} 個檔案略過：連結或特殊檔案）", found.skipped));
    }
    let names = |list: &[String], total: usize, capped: bool| {
        if total == 0 {
            return None;
        }
        let mut shown = list.join(", ");
        if total > list.len() {
            shown.push_str(&format!(" +{} more", total - list.len()));
        }
        if capped {
            shown.push('+');
        }
        Some(shown)
    };
    if let Some(ignored) = names(
        &found.ignored_names,
        found.ignored_total,
        found.ignored_capped,
    ) {
        en.push_str(&format!(
            ". Ignored files stay in {} (not carried): {ignored}",
            found.old_folder
        ));
        zh.push_str(&format!(
            "。忽略檔案留在 {}（不攜帶）：{ignored}",
            found.old_folder
        ));
    }
    if let Some(secrets) = names(&found.secret_names, found.secret_total, false) {
        en.push_str(&format!(
            ". Secret-looking files were NOT carried, in {}: {secrets}",
            found.old_folder
        ));
        zh.push_str(&format!(
            "。疑似機密檔案未攜帶，在 {}：{secrets}",
            found.old_folder
        ));
    }
    if !found.state_note.trim().is_empty() {
        en.push_str(&format!(". Note: {}", found.state_note));
        zh.push_str(&format!("。注意：{}", found.state_note));
    }
    wefton_foundation::eprintln_clean!("{en} / {zh}");
    Ok(())
}

/// The hand-over's word for a carry-free finish: what was decided and
/// what stays where, named.
pub(super) fn print_pending_word(plan: &CarryPlan, found: &Pending) -> Result<(), WeftonError> {
    if found.kind == "carry" {
        return print_carried(plan, found);
    }
    if found.kind == "skipped" {
        print_skipped(&found.from, &inspect_old_work(plan, &found.from));
        return Ok(());
    }
    let old = if found.old_folder.trim().is_empty() {
        "-".to_string()
    } else {
        found.old_folder.clone()
    };
    let mut en = format!(
        "Hand-over to {} carries no work ({}); the old folder {old} stays as it was",
        plan.seat, found.word,
    );
    let mut zh = format!(
        "移交給 {} 未攜帶工作（{}）；舊資料夾 {old} 原處未動",
        plan.seat, found.word,
    );
    if found.ignored_total > 0 {
        let mut shown = found.ignored_names.join(", ");
        if found.ignored_total > found.ignored_names.len() {
            shown.push_str(&format!(
                " +{} more",
                found.ignored_total - found.ignored_names.len()
            ));
        }
        if found.ignored_capped {
            shown.push('+');
        }
        if found.old_head.is_none() {
            en.push_str(&format!(". Files stay in {old}: {shown}"));
            zh.push_str(&format!("。檔案留在 {old}：{shown}"));
        } else {
            en.push_str(&format!(
                ". Ignored files stay in {old} (not carried): {shown}"
            ));
            zh.push_str(&format!("。忽略檔案留在 {old}（不攜帶）：{shown}"));
        }
    }
    if found.secret_total > 0 {
        let mut shown = found.secret_names.join(", ");
        if found.secret_total > found.secret_names.len() {
            shown.push_str(&format!(
                " +{} more",
                found.secret_total - found.secret_names.len()
            ));
        }
        en.push_str(&format!(
            ". Secret-looking files were NOT carried, in {old}: {shown}"
        ));
        zh.push_str(&format!("。疑似機密檔案未攜帶，在 {old}：{shown}"));
    }
    if !found.state_note.trim().is_empty() {
        en.push_str(&format!(". Note: {}", found.state_note));
        zh.push_str(&format!("。注意：{}", found.state_note));
    }
    wefton_foundation::eprintln_clean!("{en} / {zh}");
    Ok(())
}

pub(super) fn print_skipped(_from: &str, summary: &SkippedSummary) {
    wefton_foundation::eprintln_clean!(
        "hand-over proceeds WITHOUT the old seat's work (leader decision): {} stays behind / 移交不攜帶舊席位的工作（領導者決定）：{} 留在原處",
        summary.describe(),
        summary.describe(),
    );
}

pub(super) fn final_skipped(plan: &CarryPlan, old: &str, summary: &SkippedSummary) -> JsonValue {
    let strings =
        |names: &[String]| JsonValue::Array(names.iter().cloned().map(JsonValue::String).collect());
    let (ignored_names, ignored_total, ignored_capped, secret_names, secret_total, files) =
        match &summary.work {
            Some(work) => (
                work.ignored_names.clone(),
                work.ignored_total,
                work.ignored_capped,
                work.secrets
                    .iter()
                    .take(CARRY_MAX_NAMES)
                    .map(|name| String::from_utf8_lossy(name).into_owned())
                    .collect::<Vec<_>>(),
                work.secrets.len(),
                work.uncommitted_files(),
            ),
            None => (Vec::new(), 0, false, Vec::new(), 0, 0),
        };
    JsonValue::Object(BTreeMap::from([
        (
            "state".to_string(),
            JsonValue::String("skipped".to_string()),
        ),
        ("from".to_string(), JsonValue::String(old.to_string())),
        ("to".to_string(), JsonValue::String(plan.seat.to_string())),
        (
            "oldFolder".to_string(),
            JsonValue::String(summary.folder.clone()),
        ),
        (
            "reason".to_string(),
            JsonValue::String("leader-decision".to_string()),
        ),
        (
            "uncommittedFiles".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(files as u64)),
        ),
        ("ignoredNames".to_string(), strings(&ignored_names)),
        (
            "ignoredTotal".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(ignored_total as u64)),
        ),
        ("ignoredCapped".to_string(), JsonValue::Bool(ignored_capped)),
        ("secretNames".to_string(), strings(&secret_names)),
        (
            "secretTotal".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(secret_total as u64)),
        ),
        (
            "at".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(now_secs())),
        ),
    ]))
}
