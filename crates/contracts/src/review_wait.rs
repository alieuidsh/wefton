//! The wish of a review no seat can take yet, kept on its task.
//! 尚無席位可接的審查，在任務上留下的待辦。

use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonNumber, JsonValue};

/// The task field.
pub const SEAT_WAIT: &str = "reviewSeatWait";

/// The stored reason of a genuine wait for a reviewer seat of another
/// vendor. Failed starts store their own reason instead, so only this
/// reason means "another vendor".
pub const NO_OTHER_VENDOR_SEAT_REASON: &str = "no seat of another vendor";

pub const DISPATCH_WAIT: &str = "dispatch";

pub const DISPATCH_WAIT_NOTICE: &str = "The review starts by itself as soon as a reviewer can take it / 有審查員可接手時，審查會自動開始";

/// The explicit dispatch request for this report round, when one is waiting.
pub fn dispatch_wait(fields: &BTreeMap<String, JsonValue>) -> Option<(&str, &str, bool)> {
    let wish = object_fields(fields.get(SEAT_WAIT)?)?;
    let first = JsonValue::Number(JsonNumber::Unsigned(1));
    if wish.get("revision") != Some(fields.get("reportRevision").unwrap_or(&first)) {
        return None;
    }
    let request = object_fields(wish.get(DISPATCH_WAIT)?)?;
    Some((
        non_empty_str(request, "plan")?,
        non_empty_str(request, "actor")?,
        request.get("overrideDiversity") == Some(&JsonValue::Bool(true)),
    ))
}

/// The task field that keeps why the instruction-file check could not be
/// read. Present only when the check failed and the task counts as changed.
pub const INSTRUCTION_CHECK_REASON: &str = "instructionFileCheckReason";

/// The one task field that holds the names of the changed files whose
/// lines the person's list kept from the reviewer. Every surface that
/// speaks about them derives its sentence from this field alone.
pub const UNREVIEWED_FILES_FIELD: &str = "reviewProtectedFiles";

/// The one sentence that names a file the reviewer never saw. The
/// reviewer, the task record and the leader all use this wording.
pub fn unreviewed_sentence(path: &str) -> String {
    format!("not reviewed: {path} (on the person's list)")
}

/// The names held in the one field, in stored order.
pub fn unreviewed_names(fields: &BTreeMap<String, JsonValue>) -> Vec<String> {
    match fields.get(UNREVIEWED_FILES_FIELD) {
        Some(JsonValue::Array(names)) => names
            .iter()
            .filter_map(|name| match name {
                JsonValue::String(name) if !name.is_empty() => Some(name.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// One sentence per unreviewed name, all from the one field.
pub fn unreviewed_sentences(fields: &BTreeMap<String, JsonValue>) -> Vec<String> {
    unreviewed_names(fields)
        .iter()
        .map(|name| unreviewed_sentence(name))
        .collect()
}

/// Why a tracked path stays hidden: the person's own red list, a built-in
/// rule, or a secret-shaped name the review copy leaves out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HiddenKind {
    OwnRule,
    BuiltInRule,
    SecretName,
}

/// The stored fact a hidden-file notice is made from: a sample of hidden
/// paths with their kinds, and the true counts. The text is never stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenFact {
    pub paths: Vec<(String, HiddenKind)>,
    pub total: usize,
    pub own_total: usize,
    pub builtin_total: usize,
}

/// The key a check row carries its fact under; an old row without it gives no note.
pub const HIDDEN_FACT_KEY: &str = "hiddenFact";

/// The task field that keeps the review copy's omission fact.
pub const OMITTED_FILES_FIELD: &str = "reviewOmittedFiles";

const NOTICE_BYTES: usize = 4096;
const FAIL_WARNING: &str = " The failure may come from them / 這次失敗可能來自它們";

/// A committed path for trusted text: quoted with control characters
/// escaped, cut to 120 characters with a mark and its closing quote kept.
pub fn escape_name(name: &str) -> String {
    let escaped = format!("{name:?}");
    if escaped.chars().count() <= 120 {
        return escaped;
    }
    let mut cut: String = escaped.chars().take(118).collect();
    cut.push('…');
    cut.push('"');
    cut
}

/// Joins escaped names to fit `budget` bytes: trailing names give way to
/// "and N more", so the fixed messages around them are never cut.
fn fit_list(sample: &[String], total: usize, budget: usize) -> String {
    let mut shown: Vec<String> = sample.iter().map(|name| escape_name(name)).collect();
    loop {
        let mut names = shown.join(", ");
        if total > shown.len() {
            if !names.is_empty() {
                names.push_str(", ");
            }
            names.push_str(&format!("and {} more", total - shown.len()));
        }
        if names.len() <= budget || shown.is_empty() {
            return names;
        }
        shown.pop();
    }
}

fn kind_tag(kind: HiddenKind) -> &'static str {
    match kind {
        HiddenKind::OwnRule => "own",
        HiddenKind::BuiltInRule => "builtin",
        HiddenKind::SecretName => "secret",
    }
}

fn kind_of(tag: &str) -> Option<HiddenKind> {
    match tag {
        "own" => Some(HiddenKind::OwnRule),
        "builtin" => Some(HiddenKind::BuiltInRule),
        "secret" => Some(HiddenKind::SecretName),
        _ => None,
    }
}

struct NoticeGroup<'a> {
    names: &'a [String],
    total: usize,
    head_en: &'static str,
    tail_en: &'static str,
    head_zh: &'static str,
    tail_zh: &'static str,
}

fn fact_count(fact: &BTreeMap<String, JsonValue>, key: &str) -> Option<usize> {
    match fact.get(key) {
        Some(JsonValue::Number(total)) => total.as_u64().and_then(|n| usize::try_from(n).ok()),
        _ => None,
    }
}

impl HiddenFact {
    /// The first eight hidden paths of each red kind, with the true counts.
    pub fn from_withheld(withheld: &[(String, bool)]) -> Self {
        let mut own = Vec::new();
        let mut builtin = Vec::new();
        let (mut own_total, mut builtin_total) = (0, 0);
        for (path, own_rule) in withheld {
            if *own_rule {
                own_total += 1;
                if own.len() < 8 {
                    own.push(path.clone());
                }
            } else {
                builtin_total += 1;
                if builtin.len() < 8 {
                    builtin.push(path.clone());
                }
            }
        }
        let mut paths = Vec::new();
        paths.extend(own.into_iter().map(|path| (path, HiddenKind::OwnRule)));
        paths.extend(
            builtin
                .into_iter()
                .map(|path| (path, HiddenKind::BuiltInRule)),
        );
        HiddenFact {
            paths,
            total: withheld.len(),
            own_total,
            builtin_total,
        }
    }

    pub fn to_json(&self) -> JsonValue {
        JsonValue::Object(BTreeMap::from([
            (
                "total".into(),
                JsonValue::Number(JsonNumber::from_u64(self.total as u64)),
            ),
            (
                "own_total".into(),
                JsonValue::Number(JsonNumber::from_u64(self.own_total as u64)),
            ),
            (
                "builtin_total".into(),
                JsonValue::Number(JsonNumber::from_u64(self.builtin_total as u64)),
            ),
            (
                "paths".into(),
                JsonValue::Array(
                    self.paths
                        .iter()
                        .map(|(path, kind)| {
                            JsonValue::Object(BTreeMap::from([
                                ("path".into(), JsonValue::String(path.clone())),
                                ("kind".into(), JsonValue::String(kind_tag(*kind).into())),
                            ]))
                        })
                        .collect(),
                ),
            ),
        ]))
    }

    /// The union of the shown rows' paths with the true counts kept.
    pub fn join(facts: impl Iterator<Item = HiddenFact>) -> Option<Self> {
        let mut out = HiddenFact {
            paths: Vec::new(),
            total: 0,
            own_total: 0,
            builtin_total: 0,
        };
        let mut any = false;
        for fact in facts {
            any = true;
            out.total = out.total.max(fact.total);
            out.own_total = out.own_total.max(fact.own_total);
            out.builtin_total = out.builtin_total.max(fact.builtin_total);
            for entry in fact.paths {
                if !out.paths.contains(&entry) {
                    out.paths.push(entry);
                }
            }
        }
        any.then_some(out)
    }

    /// Reads a stored fact; anything absent or malformed gives no fact and no error.
    pub fn from_json(value: &JsonValue) -> Option<Self> {
        let fact = match value {
            JsonValue::Object(fact) => fact,
            _ => return None,
        };
        let mut paths = Vec::new();
        if let Some(JsonValue::Array(names)) = fact.get("paths") {
            for name in names {
                let JsonValue::Object(name) = name else {
                    return None;
                };
                let (Some(JsonValue::String(path)), Some(JsonValue::String(kind))) =
                    (name.get("path"), name.get("kind"))
                else {
                    return None;
                };
                paths.push((path.clone(), kind_of(kind)?));
            }
        }
        Some(HiddenFact {
            paths,
            total: fact_count(fact, "total")?,
            own_total: fact_count(fact, "own_total")?,
            builtin_total: fact_count(fact, "builtin_total")?,
        })
    }
}

/// The one function that makes hidden-file text: fixed parts complete
/// first in both languages, then whole names fill what is left of 4,096
/// bytes. Nothing is appended to or sliced from the finished text.
pub fn hidden_notice(fact: &HiddenFact, failed: bool) -> String {
    let mut own = Vec::new();
    let mut builtin = Vec::new();
    let mut secret = Vec::new();
    for (path, kind) in &fact.paths {
        match kind {
            HiddenKind::OwnRule => own.push(path.clone()),
            HiddenKind::BuiltInRule => builtin.push(path.clone()),
            HiddenKind::SecretName => secret.push(path.clone()),
        }
    }
    if fact.own_total == 0 && fact.builtin_total == 0 {
        let en_head = format!(
            "{} tracked file(s) exist in the commit but are left out of this copy on purpose (for example a secret-shaped name): ",
            fact.total
        );
        let en_tail = ". Their absence is no finding.";
        let zh_head = format!(
            "{} 個已追蹤檔案存在於提交中，但基於保護目的未放入此副本（例如名稱像機密者）：",
            fact.total
        );
        let zh_tail = "。缺少它們不是問題。";
        let warn = if failed { FAIL_WARNING } else { "" };
        let fixed = en_head.len()
            + en_tail.len()
            + zh_head.len()
            + zh_tail.len()
            + " / ".len()
            + warn.len();
        let names = fit_list(&secret, fact.total, NOTICE_BYTES.saturating_sub(fixed) / 2);
        return format!("{en_head}{names}{en_tail} / {zh_head}{names}{zh_tail}{warn}");
    }
    let groups = [
        NoticeGroup {
            names: &own,
            total: fact.own_total,
            head_en: " hidden by your red-list.txt: ",
            tail_en: ". Take them out of red-list.txt (or add a `!` exception for them) and report again",
            head_zh: " 個被您的 red-list.txt 隱藏：",
            tail_zh: "。請將它們移出 red-list.txt（或為它們加上 `!` 例外）後重新回報",
        },
        NoticeGroup {
            names: &builtin,
            total: fact.builtin_total,
            head_en: " hidden by built-in rules: ",
            tail_en: ". Give each file another name or path outside the built-in list, then report again",
            head_zh: " 個被內建規則隱藏：",
            tail_zh: "。請為每個檔案另取名稱或路徑（新名稱或路徑同樣必須避開內建清單），完成後請重新回報",
        },
        NoticeGroup {
            names: &secret,
            total: fact
                .total
                .saturating_sub(fact.own_total)
                .saturating_sub(fact.builtin_total),
            head_en: " secret-shaped name(s) left out: ",
            tail_en: ". Give each file another name that is not secret-shaped, then report again",
            head_zh: " 個因名稱像機密被略過：",
            tail_zh: "。請為每個檔案改取不像機密的名稱，完成後請重新回報",
        },
    ];
    let live: Vec<_> = groups
        .iter()
        .filter(|group| !group.names.is_empty() || group.total > 0)
        .collect();
    let intro = format!(
        "check copy hides the content of {} tracked file(s): ",
        fact.total
    );
    let zh_intro = format!(" / 檢查副本隱藏了 {} 個已追蹤檔案的內容：", fact.total);
    let warn = if failed { FAIL_WARNING } else { "" };
    let mut fixed = intro.len() + zh_intro.len() + warn.len();
    for group in &live {
        fixed += group.total.to_string().len() * 2
            + group.head_en.len()
            + group.tail_en.len()
            + group.head_zh.len()
            + group.tail_zh.len();
    }
    fixed += live.len().saturating_sub(1) * ("; ".len() + "；".len());
    let per_group = NOTICE_BYTES.saturating_sub(fixed) / (2 * live.len().max(1));
    let mut parts = Vec::new();
    let mut zh = Vec::new();
    for group in &live {
        let fitted = fit_list(group.names, group.total, per_group);
        parts.push(format!(
            "{}{}{}{}",
            group.total, group.head_en, fitted, group.tail_en
        ));
        zh.push(format!(
            "{}{}{}{}",
            group.total, group.head_zh, fitted, group.tail_zh
        ));
    }
    format!(
        "{intro}{}{zh_intro}{}{warn}",
        parts.join("; "),
        zh.join("；")
    )
}

/// What a reviewer hears of the files its copy leaves out: how many, never
/// which. A protected name can itself be private, and a reviewer often runs
/// at another vendor; the person reads the names in `hidden_notice`.
pub fn hidden_notice_for_reviewer(fact: &HiddenFact) -> String {
    let total = fact.total;
    format!(
        "{total} tracked file(s) exist in the commit but are left out of this copy on purpose (a protection rule, or a name that looks secret); their names are not given here. Their absence is no finding. / {total} 個已追蹤檔案存在於提交中，但基於保護目的未放入此副本（保護規則，或名稱像機密者），此處不列出名稱。缺少它們不是問題。"
    )
}

/// An instruction file by its own name, at any depth and in any letter case.
const INSTRUCTION_FILES: &[&str] = &[
    "agent.md",
    "agents.md",
    "agents.override.md",
    "claude.md",
    "claude.local.md",
    "gemini.md",
    "grok.md",
    "muse.md",
    ".cursorrules",
];

/// Whether a repository path is an instruction file: a settings file or anything in a
/// command-line folder (the table of `project_autorun`, which also decides what an agent sees),
/// anything below `.github/instructions/`, and the names above, at any depth and in any case.
/// The one classifier every instruction-file question asks: the review
/// copy, the t3-only rule, the off notice and promote's lines.
pub fn is_instruction_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    crate::project_autorun::is_protected(path)
        || format!("/{lower}/").contains("/.github/instructions/")
        || lower
            .split('/')
            .any(|name| INSTRUCTION_FILES.contains(&name))
}

/// Whether a link at this repository path can stand where an instruction
/// path would resolve below it: the link's own path, or a folder such as `.github` that
/// holds one. Both the review copy (the base version stands where such a link is) and the
/// changed-name check (a changed name may be the link) ask this one function.
pub fn is_instruction_link_path(path: &str) -> bool {
    is_instruction_path(path) || crate::project_autorun::is_guarded(path, true)
}

/// Every write that changes a task's state, its report or its assignee ends
/// the wish of the report that was: called with the fields being written.
/// 任務狀態、回報或受派人一變，舊回報的待辦就結束。
pub fn end_review_wait(fields: &mut BTreeMap<String, JsonValue>) {
    fields.remove(SEAT_WAIT);
}

/// How many files a line names that programs run by themselves.
const NAMED: usize = 20;

/// "changes the instruction file X" and "adds or changes files that programs on your computer
/// run by themselves: Y", for every line that lets a change through: English and 繁體中文.
/// `None` when the report changes none. When the check itself could not be read, the reason
/// is named instead: the task counts as changed.
pub fn instruction_note(fields: &BTreeMap<String, JsonValue>) -> Option<String> {
    let paths: Vec<&str> = match fields.get("instructionFileChanges") {
        Some(JsonValue::Array(paths)) => paths
            .iter()
            .filter_map(|path| match path {
                JsonValue::String(path) => Some(path.as_str()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let reason: Option<&str> = match fields.get(INSTRUCTION_CHECK_REASON) {
        Some(JsonValue::String(reason)) if !reason.trim().is_empty() => Some(reason.as_str()),
        _ => None,
    };
    // A path that came in through a link carries an ordinary name: an instruction file.
    let (host, instructions): (Vec<_>, Vec<_>) =
        paths.into_iter().partition(|path| only_host_file(path));
    let (mut en, mut zh) = (Vec::new(), Vec::new());
    if !instructions.is_empty() {
        let list = instructions.join(", ");
        en.push(format!("changes the instruction file {list}"));
        zh.push(format!("變更了指示檔 {list}"));
    }
    if !host.is_empty() {
        let named = |text: fn(crate::project_autorun::Reason) -> &'static str| {
            host.iter()
                .take(NAMED)
                .filter_map(|path| {
                    let reason = crate::host_files::host_place(crate::host_files::found_at(path))?;
                    Some(format!("{path} ({})", text(reason)))
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let more = host.len() > NAMED;
        en.push(format!(
            "adds or changes files that programs on your computer run or obey by themselves: {}{}",
            named(|reason| reason.en),
            if more {
                ", and more (see the diff)"
            } else {
                ""
            }
        ));
        zh.push(format!(
            "新增或變更了你電腦上的程式會自行執行或遵從的檔案：{}{}",
            named(|reason| reason.zh),
            if more {
                "，以及其他（見差異）"
            } else {
                ""
            }
        ));
    }
    if let Some(reason) = reason {
        if en.is_empty() {
            en.push("changes an instruction file".into());
            zh.push("變更了指示檔".into());
        }
        en.push(format!(
            "(the instruction-file check failed: {reason}; treated as changed)"
        ));
        zh.push(format!("（指示檔檢查失敗：{reason}，視為已變更）"));
    }
    (!en.is_empty()).then(|| format!("{} / {}", en.join("; "), zh.join("；")))
}

/// Whether the kept name is a file that programs run by themselves and no instruction file.
pub fn only_host_file(name: &str) -> bool {
    let place = crate::host_files::found_at(name);
    crate::host_files::host_place(place).is_some() && !is_instruction_link_path(place)
}

/// Why a wish whose review could not be started is still waiting, when it is one.
/// 審查無法開始時留下的原因。
pub fn start_failure(fields: &BTreeMap<String, JsonValue>) -> Option<(&str, u64)> {
    let Some(JsonValue::Object(wish)) = fields.get(SEAT_WAIT) else {
        return None;
    };
    match (wish.get("failed"), wish.get("reason"), wish.get("nextAt")) {
        (
            Some(JsonValue::Bool(true)),
            Some(JsonValue::String(reason)),
            Some(JsonValue::Number(JsonNumber::Unsigned(next))),
        ) => Some((reason, *next)),
        _ => None,
    }
}

/// Why the notice of a kept start failure could not be sent, when the record
/// says. The failure stands whether or not anybody heard it.
pub fn notice_error(fields: &BTreeMap<String, JsonValue>) -> Option<&str> {
    let Some(JsonValue::Object(wish)) = fields.get(SEAT_WAIT) else {
        return None;
    };
    match wish.get("noticeError") {
        Some(JsonValue::String(why)) if !why.trim().is_empty() => Some(why),
        _ => None,
    }
}

/// The detail of an error that says a review could not be started.
pub const START_FAILED: &str = "reviewStart";
/// A refused filesystem boundary on the assigned review copy, known before sending.
pub const COPY_START_REFUSAL: &str = "review_copy_boundary";

fn non_empty_str<'a>(fields: &'a BTreeMap<String, JsonValue>, key: &str) -> Option<&'a str> {
    match fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.as_str()),
        _ => None,
    }
}

fn object_fields(value: &JsonValue) -> Option<&BTreeMap<String, JsonValue>> {
    match value {
        JsonValue::Object(map) => Some(map),
        _ => None,
    }
}

/// True when the recorded task carries a verified restack scope bound to
/// its current tip, so the verdict settles only the restack delta.
pub fn scoped_restack_verdict(fields: &BTreeMap<String, JsonValue>) -> bool {
    fields
        .get("restackScope")
        .and_then(crate::restack_scope::RestackScope::from_json)
        .is_some_and(|s| {
            s.verify()
                && non_empty_str(fields, "tip") == Some(&s.new_tip)
                && matches!(fields.get("restack"), Some(JsonValue::Object(r))
                    if non_empty_str(r, "target") == Some(&s.new_base)
                        && non_empty_str(r, "reviewed") == Some(&s.old_tip)
                        && non_empty_str(r, "oldBase") == Some(&s.old_base))
        })
}

/// Single source of truth for the base commit of a task's reviewed diff.
/// A worker/engineer seat's recorded base is where its folder was cut, not
/// where this task started, so it is never used as a fallback for those roles.
pub fn review_diff_base<'a>(
    task: &'a BTreeMap<String, JsonValue>,
    worker: Option<&'a BTreeMap<String, JsonValue>>,
) -> Option<&'a str> {
    if scoped_restack_verdict(task) {
        return task
            .get("restackScope")
            .and_then(object_fields)
            .and_then(|s| non_empty_str(s, "newBase"));
    }
    task.get("winCandidate")
        .and_then(object_fields)
        .and_then(|candidate| non_empty_str(candidate, "base"))
        .or_else(|| non_empty_str(task, "assignedBase"))
        .or_else(|| non_empty_str(task, "base"))
        .or_else(|| {
            let worker = worker?;
            (!matches!(non_empty_str(worker, "role"), Some("worker" | "engineer")))
                .then(|| non_empty_str(worker, "base"))
                .flatten()
        })
}

/// Single source of truth for the `(base, tip)` endpoints of a task's
/// reviewed diff. Returns `None` when either endpoint is missing or empty.
pub fn review_diff_endpoints<'a>(
    task: &'a BTreeMap<String, JsonValue>,
    worker: Option<&'a BTreeMap<String, JsonValue>>,
) -> Option<(&'a str, &'a str)> {
    let base = review_diff_base(task, worker)?;
    let tip = non_empty_str(task, "tip")?;
    Some((base, tip))
}

#[cfg(test)]
mod review_diff_endpoints_tests {
    use super::*;

    fn s(value: &str) -> JsonValue {
        JsonValue::String(value.into())
    }

    fn map(pairs: &[(&str, JsonValue)]) -> BTreeMap<String, JsonValue> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.clone()))
            .collect()
    }

    #[test]
    fn base_precedence_and_worker_fallback() {
        let worker = map(&[("role", s("worker")), ("base", s("seat-base"))]);
        let other = map(&[("role", s("reviewer")), ("base", s("other-base"))]);

        // winCandidate.base wins over assignedBase and base
        let task = map(&[
            (
                "winCandidate",
                JsonValue::Object(map(&[("base", s("win-base"))])),
            ),
            ("assignedBase", s("assigned-base")),
            ("base", s("task-base")),
            ("tip", s("tip-sha")),
        ]);
        assert_eq!(
            review_diff_endpoints(&task, Some(&worker)),
            Some(("win-base", "tip-sha"))
        );

        // assignedBase wins over base
        let task = map(&[
            ("assignedBase", s("assigned-base")),
            ("base", s("task-base")),
            ("tip", s("tip-sha")),
        ]);
        assert_eq!(
            review_diff_endpoints(&task, Some(&worker)),
            Some(("assigned-base", "tip-sha"))
        );

        // base when assignedBase absent
        let task = map(&[("base", s("task-base")), ("tip", s("tip-sha"))]);
        assert_eq!(
            review_diff_endpoints(&task, Some(&worker)),
            Some(("task-base", "tip-sha"))
        );

        // worker/engineer seat base is NEVER used as fallback
        let task = map(&[("tip", s("tip-sha"))]);
        assert_eq!(review_diff_endpoints(&task, Some(&worker)), None);
        // non-worker role may fall back to seat base
        assert_eq!(
            review_diff_endpoints(&task, Some(&other)),
            Some(("other-base", "tip-sha"))
        );
    }

    #[test]
    fn scoped_restack_uses_new_base_and_tip() {
        let old_base = "1".repeat(40);
        let old_tip = "2".repeat(40);
        let new_base = "3".repeat(40);
        let new_tip = "4".repeat(40);
        let scope = crate::restack_scope::RestackScope::new(
            old_base.clone(),
            old_tip.clone(),
            new_base.clone(),
            new_tip.clone(),
            true,
            vec!["a.rs".into()],
            vec![],
            vec![],
        );
        let task = map(&[
            ("tip", s(&new_tip)),
            ("base", s("ignored-base")),
            ("restackScope", scope.to_json()),
            (
                "restack",
                JsonValue::Object(map(&[
                    ("target", s(&new_base)),
                    ("reviewed", s(&old_tip)),
                    ("oldBase", s(&old_base)),
                ])),
            ),
        ]);
        assert!(scoped_restack_verdict(&task));
        assert_eq!(
            review_diff_endpoints(&task, None),
            Some((new_base.as_str(), new_tip.as_str()))
        );
    }
}

#[cfg(test)]
mod notice_error_tests {
    use super::{SEAT_WAIT, notice_error};
    use wefton_foundation::core_error::JsonValue;

    fn fields(pairs: Vec<(&str, JsonValue)>) -> std::collections::BTreeMap<String, JsonValue> {
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect()
    }

    #[test]
    fn the_kept_notice_error_is_read_back() {
        let with = fields(vec![(
            SEAT_WAIT,
            JsonValue::Object(fields(vec![(
                "noticeError",
                JsonValue::String("agent not found in project".to_string()),
            )])),
        )]);
        assert_eq!(notice_error(&with), Some("agent not found in project"));
        let without = fields(vec![(
            SEAT_WAIT,
            JsonValue::Object(fields(vec![(
                "reason",
                JsonValue::String("full".to_string()),
            )])),
        )]);
        assert_eq!(notice_error(&without), None);
        let empty = fields(vec![(
            SEAT_WAIT,
            JsonValue::Object(fields(vec![(
                "noticeError",
                JsonValue::String("  ".to_string()),
            )])),
        )]);
        assert_eq!(notice_error(&empty), None);
        assert_eq!(notice_error(&fields(vec![])), None);
    }
}

#[cfg(test)]
mod note_tests {
    use super::*;

    #[test]
    fn the_note_has_two_groups_and_says_what_runs() {
        let fields = |paths: &[String]| {
            BTreeMap::from([(
                "instructionFileChanges".to_string(),
                JsonValue::Array(paths.iter().cloned().map(JsonValue::String).collect()),
            )])
        };
        let note = instruction_note(&fields(&[
            "CLAUDE.md".into(),
            ".vscode/tasks.json".into(),
            crate::host_files::read_as("ci/a.yml", ".github/workflows/a.yml"),
        ]));
        let note = note.unwrap();
        for part in [
            "changes the instruction file CLAUDE.md; adds or changes files",
            ".vscode/tasks.json (an editor runs its tasks",
            "ci/a.yml, read as .github/workflows/a.yml (the CI runs it",
            "變更了指示檔 CLAUDE.md；新增或變更了",
        ] {
            assert!(note.contains(part), "{part}: {note}");
        }
        let many: Vec<String> = (0..30).map(|n| format!(".husky/{n:02}")).collect();
        let note = instruction_note(&fields(&many)).unwrap();
        assert!(
            note.contains(".husky/19") && !note.contains(".husky/20"),
            "{note}"
        );
        assert!(note.contains("and more"), "{note}");
        assert!(!note.contains("instruction file"), "{note}");
        assert_eq!(instruction_note(&BTreeMap::new()), None);
    }

    #[test]
    fn unreviewed_sentences_come_from_the_one_field() {
        let fields = BTreeMap::from([(
            UNREVIEWED_FILES_FIELD.to_string(),
            JsonValue::Array(vec![
                JsonValue::String("src/secret.py".into()),
                JsonValue::String("docs/x.md".into()),
            ]),
        )]);
        assert_eq!(
            unreviewed_sentences(&fields),
            vec![
                "not reviewed: src/secret.py (on the person's list)".to_string(),
                "not reviewed: docs/x.md (on the person's list)".to_string(),
            ]
        );
        assert!(unreviewed_sentences(&BTreeMap::new()).is_empty());
    }
}

#[cfg(test)]
mod instruction_descendant_tests {
    use super::is_instruction_path;

    #[test]
    fn singular_agent_instructions_count_at_any_depth_and_case() {
        for name in ["AGENT.md", "nested/Agent.MD", "sub/agent.md/payload"] {
            assert!(is_instruction_path(name), "{name}");
        }
        assert!(!is_instruction_path("nested/other.agent.md"));
    }

    #[test]
    fn instruction_file_names_include_descendants() {
        for path in [
            "AGENTS.md/payload",
            "nested/CLAUDE.local.md/payload",
            ".github/copilot-instructions.md/payload",
            "nested/.github/copilot-instructions.md/payload",
        ] {
            assert!(is_instruction_path(path), "{path}");
        }
        assert!(!is_instruction_path("AGENTS.md-extra/payload"));
    }
}

#[cfg(test)]
mod hidden_fact_tests {
    use super::*;

    fn fact(
        paths: Vec<(&str, HiddenKind)>,
        total: usize,
        own: usize,
        builtin: usize,
    ) -> HiddenFact {
        HiddenFact {
            paths: paths
                .into_iter()
                .map(|(path, kind)| (path.to_string(), kind))
                .collect(),
            total,
            own_total: own,
            builtin_total: builtin,
        }
    }

    #[test]
    fn cut_name_keeps_its_closing_quote() {
        let cut = escape_name(&format!("sec/{}.txt", "n".repeat(500)));
        assert!(cut.starts_with('"') && cut.ends_with('"'), "{cut}");
        assert!(cut.contains('…'), "{cut}");
        assert!(cut.chars().count() <= 120, "{cut}");
        assert_eq!(escape_name("a\nb"), "\"a\\nb\"");
    }

    #[test]
    fn join_unions_paths_and_keeps_true_counts() {
        assert!(HiddenFact::join(Vec::new().into_iter()).is_none());
        let one = fact(vec![("a", HiddenKind::OwnRule)], 1, 1, 0);
        let two = fact(
            vec![("a", HiddenKind::OwnRule), ("b", HiddenKind::BuiltInRule)],
            2,
            1,
            1,
        );
        let joined = HiddenFact::join(vec![one, two].into_iter()).expect("joined");
        assert_eq!(joined.total, 2);
        assert_eq!(joined.own_total, 1);
        assert_eq!(joined.builtin_total, 1);
        assert_eq!(joined.paths.len(), 2, "{joined:?}");
    }

    #[test]
    fn reviewer_notice_says_missing_files_are_no_finding() {
        let fact = fact(
            vec![
                ("own.txt", HiddenKind::OwnRule),
                (".env.test", HiddenKind::BuiltInRule),
                ("credentials.rs", HiddenKind::SecretName),
            ],
            3,
            1,
            1,
        );
        let check = hidden_notice(&fact, false);
        assert!(!check.contains("no finding"), "{check}");
        assert!(check.contains("credentials.rs"), "{check}");
        let review = hidden_notice_for_reviewer(&fact);
        assert!(review.contains("Their absence is no finding"), "{review}");
        assert!(review.contains("缺少它們不是問題"), "{review}");
        assert!(review.starts_with("3 tracked file(s)"), "{review}");
        for name in ["own.txt", ".env.test", "credentials.rs"] {
            assert!(!review.contains(name), "a reviewer hears no name: {review}");
        }
        assert!(review.len() <= 4096, "{}", review.len());
    }
}
