//! The one declared list of launch conditions (O02). Launch entries gather one
//! `Result` per condition from read-only probes, then call `refuse_unless_clear`;
//! state may move only after that returned `Ok`.
use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// Declaration order is the report order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Condition {
    RuntimeAdmitted,
    ModelAndEffort,
    PolicyPresent,
    LoginApproved,
    EndpointsVerified,
    SenderResolved,
    ScopeInDataRoot,
}

pub const CONDITIONS: [Condition; 7] = [
    Condition::RuntimeAdmitted,
    Condition::ModelAndEffort,
    Condition::PolicyPresent,
    Condition::LoginApproved,
    Condition::EndpointsVerified,
    Condition::SenderResolved,
    Condition::ScopeInDataRoot,
];

impl Condition {
    pub fn id(self) -> &'static str {
        match self {
            Self::RuntimeAdmitted => "runtime_admitted",
            Self::ModelAndEffort => "model_and_effort",
            Self::PolicyPresent => "policy_present",
            Self::LoginApproved => "login_approved",
            Self::EndpointsVerified => "endpoints_verified",
            Self::SenderResolved => "sender_resolved",
            Self::ScopeInDataRoot => "scope_in_data_root",
        }
    }
}

/// One failing condition. Cause and fix are fixed catalog text per language;
/// `detail` carries the probe's own English message and is never put in a
/// zh-TW line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocker {
    pub condition: Condition,
    pub reason: String,
    pub cause_en: &'static str,
    pub cause_zh: &'static str,
    pub fix_en: &'static str,
    pub fix_zh: &'static str,
    pub detail: String,
}

type Text = (&'static str, &'static str, &'static str, &'static str);

fn catalog(condition: Condition, reason: &str) -> Text {
    match (condition, reason) {
        (Condition::RuntimeAdmitted, "runtime_transport_missing") => (
            "no transport is wired for this runtime",
            "此執行環境沒有接上傳輸層",
            "use a runtime listed by `wefton setup`, or re-run `wefton setup`",
            "請改用 `wefton setup` 列出的執行環境，或重新執行 `wefton setup`",
        ),
        (Condition::RuntimeAdmitted, "dispatch_no_runtime") => (
            "no runtime is READY",
            "沒有處於 READY 的執行環境",
            "run `wefton setup` with --runtime <id> --runtime-binary <path> --actor agent:<leader>|human:<name> to admit a runtime",
            "請執行 `wefton setup` 並加上 --runtime <id> --runtime-binary <path> --actor agent:<負責人>|human:<名稱> 以接納一個執行環境",
        ),
        (Condition::RuntimeAdmitted, "runtime_not_ready") => (
            "the requested runtime is not READY in this data directory",
            "指定的執行環境在此資料目錄中不是 READY",
            "run `wefton setup` with --runtime <id> --runtime-binary <path> --actor agent:<leader>|human:<name>, or pick a READY runtime with --runtime",
            "請執行 `wefton setup` 並加上 --runtime <id> --runtime-binary <path> --actor agent:<負責人>|human:<名稱>，或用 --runtime 指定 READY 的執行環境",
        ),
        (Condition::RuntimeAdmitted, "runtime_pool_held") => (
            "the runtime pool is on hold after earlier failures",
            "執行環境資源池因先前失敗而暫停",
            "wait for the hold to lapse or run `wefton runtime-hold clear`",
            "請等待暫停解除，或執行 `wefton runtime-hold clear`",
        ),
        (
            Condition::ModelAndEffort,
            "model_unknown" | "dispatch_no_model" | "model_not_in_catalog" | "model_ambiguous",
        ) => (
            "the model is not in the catalog for this runtime",
            "模型不在此執行環境的目錄中",
            "run `wefton maintenance` to sync the model catalog, then pass --model",
            "請執行 `wefton maintenance` 同步模型目錄，再指定 --model",
        ),
        (Condition::ModelAndEffort, "effort_unknown" | "effort_not_in_model") => (
            "the effort is not offered by this model",
            "此模型不提供所指定的 effort",
            "choose one of the efforts listed for the model",
            "請改用此模型列出的 effort",
        ),
        (Condition::ModelAndEffort, "effort_required") => (
            "the runtime needs an effort and none was named or offered",
            "執行環境需要指定強度，但未指定也無可用的預設",
            "sync the model catalog, then pass --effort with an effort the model offers",
            "請先同步模型目錄，再以 --effort 指定模型提供的強度",
        ),
        (Condition::ModelAndEffort, "model_not_launchable") => (
            "the model cannot start on this runtime on this system",
            "此模型在此系統的此執行環境上無法啟動",
            "pass --model with the model the launch serves (see detail)",
            "請以 --model 指定啟動可用的模型（見詳細訊息）",
        ),
        (Condition::RuntimeAdmitted, "runtime_launch_unsupported") => (
            "the runtime cannot start on this system in this release",
            "此執行環境在此系統的本版本中無法啟動",
            "spawn on a runtime the release launches",
            "請改用本版本可啟動的執行環境",
        ),
        (Condition::ModelAndEffort, "model_unresolved") => (
            "an effort was given without a model",
            "只指定了 effort 而沒有模型",
            "pass --model together with --effort",
            "請同時指定 --model 與 --effort",
        ),
        (Condition::PolicyPresent, _) => (
            "the project has no current launch policy",
            "專案沒有目前有效的啟動政策",
            "re-open the project with `wefton project open` to write its policy",
            "請以 `wefton project open` 重新開啟專案以寫入政策",
        ),
        (Condition::LoginApproved, "current_policy_sign_in_outside_logins") => (
            "the recorded vendor sign-in file is outside <data-dir>/logins; only wefton's own sign-in place counts",
            "記錄的供應商登入檔不在 <data-dir>/logins 底下；只有 wefton 自己的登入位置才算數",
            "run `wefton login codex` so the sign-in lands in wefton's own <data-dir>/logins; do not hand-edit codexSignInFile in context.json",
            "請執行 `wefton login codex`，讓登入存入 wefton 自己的 <data-dir>/logins；不要手動修改 context.json 的 codexSignInFile",
        ),
        (Condition::LoginApproved, "current_policy_sign_in_not_signed_in") => (
            "codex is not signed in for this data directory",
            "此資料目錄的 codex 尚未登入",
            "run `wefton login codex` to sign in",
            "請執行 `wefton login codex` 登入",
        ),
        (Condition::LoginApproved, _) => (
            "the vendor sign-in is not approved for this data directory",
            "此資料目錄尚未核准供應商登入",
            "sign in to the vendor runtime once, then re-run `wefton setup`",
            "請先登入供應商執行環境一次，再重新執行 `wefton setup`",
        ),
        (Condition::EndpointsVerified, _) => (
            "the network endpoints for this launch are not verified",
            "此次啟動的網路端點尚未驗證",
            "re-run `wefton setup` so the endpoints are verified",
            "請重新執行 `wefton setup` 以驗證端點",
        ),
        (Condition::SenderResolved, _) => (
            "the sender is not a known human or live agent of the project",
            "傳送者不是專案已知的人類或存活的代理",
            "pass --actor human:<name> or the id of a live agent in this project",
            "請以 --actor human:<名稱> 或本專案存活代理的 id 指定傳送者",
        ),
        (Condition::ScopeInDataRoot, _) => (
            "the project or agent is not inside the selected data directory",
            "專案或代理不在所選的資料目錄內",
            "use the --data-dir that holds the project, or open the project here",
            "請使用存放該專案的 --data-dir，或在此開啟專案",
        ),
        (Condition::RuntimeAdmitted, _) => (
            "the runtime cannot be admitted for launch",
            "執行環境無法被接納以供啟動",
            "run `wefton setup` and retry",
            "請執行 `wefton setup` 後重試",
        ),
        (Condition::ModelAndEffort, "effort_not_supported") => (
            "this runtime has no confirmed effort level matching the request",
            "此執行環境沒有符合請求且已確認的強度",
            "run `wefton maintenance --only models --actor human:<name>` to read this runtime's models and effort levels, or omit --effort",
            "請執行 `wefton maintenance --only models --actor human:<名稱>` 讀取此執行環境的模型與強度清單，或省略 --effort",
        ),
        (Condition::ModelAndEffort, _) => (
            "the model or effort cannot be resolved",
            "無法決定模型或 effort",
            "pass --model and --effort, or run `wefton maintenance --actor human:<name>`",
            "請指定 --model 與 --effort，或執行 `wefton maintenance --actor human:<名稱>`",
        ),
    }
}

pub fn blocker(condition: Condition, error: &WeftonError) -> Blocker {
    let reason = match error.details.get("reason") {
        Some(JsonValue::String(reason)) if !reason.is_empty() => reason.clone(),
        _ => condition.id().to_owned(),
    };
    let (cause_en, cause_zh, fix_en, fix_zh) = catalog(condition, &reason);
    Blocker {
        condition,
        reason,
        cause_en,
        cause_zh,
        fix_en,
        fix_zh,
        detail: error.message.clone(),
    }
}

fn json_text(value: &str) -> JsonValue {
    JsonValue::String(value.to_owned())
}

pub fn blockers_json(blockers: &[Blocker]) -> JsonValue {
    JsonValue::Array(
        blockers
            .iter()
            .map(|b| {
                JsonValue::Object(BTreeMap::from([
                    ("condition".into(), json_text(b.condition.id())),
                    ("reason".into(), json_text(&b.reason)),
                    ("cause".into(), json_text(b.cause_en)),
                    ("cause_zh_tw".into(), json_text(b.cause_zh)),
                    ("fix".into(), json_text(b.fix_en)),
                    ("fix_zh_tw".into(), json_text(b.fix_zh)),
                    ("detail".into(), json_text(&b.detail)),
                ]))
            })
            .collect(),
    )
}

/// The refusal text carries every blocker itself because the installed CLI
/// prints only `message` for an error.
fn render(blockers: &[Blocker]) -> String {
    let n = blockers.len();
    let mut text = format!(
        "launch_blocked: {n} launch condition(s) failed; nothing was changed / {n} 項啟動條件未通過；未變更任何狀態"
    );
    for b in blockers {
        // The probe's own message often names the exact value (a closest
        // catalog id, a path); the fixed catalog text alone would lose it.
        let detail = if b.detail.is_empty() {
            String::new()
        } else {
            format!(" [{}]", b.detail)
        };
        text.push_str(&format!(
            "\n- [{}] {}: {}{detail}. Fix: {}. / 原因：{}。修正：{}。",
            b.condition.id(),
            b.reason,
            b.cause_en,
            b.fix_en,
            b.cause_zh,
            b.fix_zh
        ));
    }
    text
}

/// `code` and (for a single failure) `reason` stay those of the failing probe
/// so callers that matched on them before this list existed keep working.
pub fn refusal(blockers: &[Blocker], code: ErrorCode) -> WeftonError {
    let reason = match blockers {
        [only] => only.reason.as_str(),
        _ => "launch_blocked",
    };
    WeftonError {
        code,
        message: render(blockers),
        details: BTreeMap::from([
            ("reason".into(), json_text(reason)),
            ("blockers".into(), blockers_json(blockers)),
        ]),
    }
}

/// Outcome of one condition probe. `NotApplicable` is for a condition the
/// platform does not have (e.g. signed-egress endpoint verification on
/// Linux): it never blocks, but it is listed explicitly in a refusal
/// instead of being silently omitted from the assembled results.
#[derive(Debug, Clone)]
pub enum ProbeOutcome {
    Pass,
    NotApplicable,
    Fail(WeftonError),
}

impl From<Result<(), WeftonError>> for ProbeOutcome {
    fn from(result: Result<(), WeftonError>) -> Self {
        match result {
            Ok(()) => Self::Pass,
            Err(error) => Self::Fail(error),
        }
    }
}

/// Fold per-condition probe results into one refusal listing all failures.
pub fn refuse_unless_clear(
    results: Vec<(Condition, Result<(), WeftonError>)>,
) -> Result<(), WeftonError> {
    refuse_unless_clear_outcomes(
        results
            .into_iter()
            .map(|(condition, result)| (condition, ProbeOutcome::from(result)))
            .collect(),
    )
}

/// Like [`refuse_unless_clear`], but for probes that can report
/// `NotApplicable`. Not-applicable conditions never block; when other
/// conditions fail they are named in the refusal (message line and a
/// `not_applicable` detail) so the gap is explicit, not omitted.
pub fn refuse_unless_clear_outcomes(
    results: Vec<(Condition, ProbeOutcome)>,
) -> Result<(), WeftonError> {
    let mut failed: Vec<(Blocker, ErrorCode)> = Vec::new();
    let mut not_applicable: Vec<Condition> = Vec::new();
    for (condition, outcome) in results {
        match outcome {
            ProbeOutcome::Pass => {}
            ProbeOutcome::NotApplicable => not_applicable.push(condition),
            ProbeOutcome::Fail(error) => {
                failed.push((blocker(condition, &error), error.code));
            }
        }
    }
    failed.sort_by_key(|(blocker, _)| blocker.condition);
    let Some((_, code)) = failed.first() else {
        return Ok(());
    };
    let code = *code;
    let blockers: Vec<Blocker> = failed.into_iter().map(|(blocker, _)| blocker).collect();
    let mut error = refusal(&blockers, code);
    if !not_applicable.is_empty() {
        not_applicable.sort();
        not_applicable.dedup();
        for condition in &not_applicable {
            error.message.push_str(&format!(
                "\n- [{}] not_applicable: not applicable on this platform / 此條件不適用於這個平台。",
                condition.id()
            ));
        }
        error.details.insert(
            "not_applicable".into(),
            JsonValue::Array(
                not_applicable
                    .iter()
                    .map(|condition| json_text(condition.id()))
                    .collect(),
            ),
        );
    }
    Err(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failing(reason: &str) -> Result<(), WeftonError> {
        Err(WeftonError {
            code: ErrorCode::NotFound,
            message: format!("probe says {reason}"),
            details: BTreeMap::from([("reason".into(), json_text(reason))]),
        })
    }

    #[test]
    fn every_failure_is_reported_in_declared_order_with_both_languages() {
        let error = refuse_unless_clear(vec![
            (Condition::SenderResolved, failing("x")),
            (Condition::RuntimeAdmitted, failing("runtime_not_ready")),
            (Condition::PolicyPresent, Ok(())),
            (Condition::ModelAndEffort, failing("model_unknown")),
        ])
        .unwrap_err();
        let Some(JsonValue::Array(items)) = error.details.get("blockers") else {
            panic!("blockers missing");
        };
        assert_eq!(items.len(), 3);
        for needle in [
            "[runtime_admitted]",
            "[model_and_effort]",
            "[sender_resolved]",
        ] {
            assert!(error.message.contains(needle), "{}", error.message);
        }
        assert!(error.message.find("[runtime_admitted]") < error.message.find("[sender_resolved]"));
        assert!(error.message.contains("修正："));
        assert!(error.message.contains("Fix:"));
        assert!(error.message.contains("[probe says"));
    }

    #[test]
    fn single_failure_keeps_its_code_and_reason() {
        let error =
            refuse_unless_clear(vec![(Condition::ModelAndEffort, failing("model_unknown"))])
                .unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(
            error.details.get("reason"),
            Some(&json_text("model_unknown"))
        );
    }

    #[test]
    fn not_applicable_never_blocks_but_is_listed_with_failures() {
        // Alone (even with passes) it is not a blocker.
        assert!(
            refuse_unless_clear_outcomes(vec![
                (Condition::EndpointsVerified, ProbeOutcome::NotApplicable),
                (Condition::RuntimeAdmitted, ProbeOutcome::Pass),
            ])
            .is_ok()
        );
        // With failures it is named explicitly, in both languages, and kept
        // out of the blockers list itself.
        let error = refuse_unless_clear_outcomes(vec![
            (Condition::EndpointsVerified, ProbeOutcome::NotApplicable),
            (
                Condition::RuntimeAdmitted,
                ProbeOutcome::from(failing("runtime_not_ready")),
            ),
        ])
        .unwrap_err();
        assert!(
            error
                .message
                .contains("[endpoints_verified] not_applicable"),
            "{}",
            error.message
        );
        assert!(error.message.contains("不適用"), "{}", error.message);
        assert_eq!(
            error.details.get("not_applicable"),
            Some(&JsonValue::Array([json_text("endpoints_verified")].into()))
        );
        let Some(JsonValue::Array(items)) = error.details.get("blockers") else {
            panic!("blockers missing");
        };
        assert_eq!(items.len(), 1, "{items:?}");
    }

    #[test]
    fn login_outside_logins_fix_names_the_real_remedy_not_bare_setup_rerun() {
        let blocker = blocker(
            Condition::LoginApproved,
            &failing("current_policy_sign_in_outside_logins").unwrap_err(),
        );
        assert!(
            blocker.fix_en.contains("`wefton login codex`"),
            "{}",
            blocker.fix_en
        );
        assert!(
            !blocker.fix_en.contains("--login-volume"),
            "recording an outside file no longer helps: {}",
            blocker.fix_en
        );
        assert!(
            !blocker.fix_en.contains("re-run `wefton setup`"),
            "{}",
            blocker.fix_en
        );
        assert!(
            blocker.fix_zh.contains("`wefton login codex`"),
            "{}",
            blocker.fix_zh
        );
        assert!(
            !blocker.fix_zh.contains("重新執行 `wefton setup`"),
            "{}",
            blocker.fix_zh
        );
        let rendered = refuse_unless_clear(vec![(
            Condition::LoginApproved,
            failing("current_policy_sign_in_outside_logins"),
        )])
        .unwrap_err();
        assert!(
            rendered.message.contains("`wefton login codex`"),
            "{}",
            rendered.message
        );
        assert!(
            !rendered.message.contains("then re-run `wefton setup`"),
            "{}",
            rendered.message
        );
    }

    #[test]
    fn all_clear_passes() {
        assert!(refuse_unless_clear(CONDITIONS.iter().map(|c| (*c, Ok(()))).collect()).is_ok());
    }

    #[test]
    fn login_not_signed_in_fix_names_the_sign_in_not_bare_setup_rerun() {
        let blocker = blocker(
            Condition::LoginApproved,
            &failing("current_policy_sign_in_not_signed_in").unwrap_err(),
        );
        assert!(
            blocker.fix_en.contains("`wefton login codex`"),
            "{}",
            blocker.fix_en
        );
        assert!(
            blocker.fix_zh.contains("`wefton login codex`"),
            "{}",
            blocker.fix_zh
        );
        assert!(
            !blocker.fix_en.contains("re-run `wefton setup`"),
            "{}",
            blocker.fix_en
        );
    }
}
