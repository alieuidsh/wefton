//! Explain the evidence separately from the deadline on a durable hold.
use std::time::SystemTime;
use wefton_contracts::usage_records::QuotaReading;
use wefton_foundation::next_command::PrintedCommand;

pub fn next_check(runtime: &str) -> &'static str {
    if wefton_usage_rules::read_parse::probe_beside_turns(runtime).0
        || wefton_usage_rules::read_parse::read_between_turns(runtime)
    {
        "While held, the runner checks every 30 minutes (5 minutes if busy). / 暫停期間執行器每 30 分鐘檢查一次（忙碌時隔 5 分鐘重試）。"
    } else {
        "The next turn reports usage. The runner retries at reset. / 下一回合會回報用量，執行器在重設時重試。"
    }
}

pub fn evidence(runtime: &str, reading: Option<&QuotaReading>, now: SystemTime) -> String {
    let window = reading.map_or_else(
        || "unknown / 未知".into(),
        |r| wefton_usage_rules::digest_view::escape_value(&r.quota.window),
    );
    let age = reading.and_then(|r| now.duration_since(r.observed_at_utc).ok());
    let (en, zh) = age.map_or_else(
        || ("unknown".into(), "未知".into()),
        |d| {
            (
                format!("{}s ago", d.as_secs()),
                format!("{} 秒前", d.as_secs()),
            )
        },
    );
    let next = next_check(runtime);
    format!(
        "{runtime} quota window {window}, last reading {en} / {runtime} 配額窗口 {window}，上次讀取 {zh}。 {next}"
    )
}

pub fn hint(
    project: &str,
    runtime: &str,
    reading: Option<&QuotaReading>,
    now: SystemTime,
) -> String {
    let evidence = evidence(runtime, reading, now);
    let command = PrintedCommand::wefton(&["usage"])
        .flag("project", project)
        .flag("runtime", runtime);
    format!("{evidence} Check now / 立即查看：{command}")
}

pub fn for_hold(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    hold: &crate::runtime_holds::RuntimeHold,
    now: SystemTime,
) -> Option<String> {
    let seat = hold.key.seat_pool();
    let runtime = seat.runtime();
    if !matches!(hold.kind, crate::runtime_holds::HoldKind::Quota { .. })
        || seat.account().is_some()
        || !wefton_usage_rules::read_parse::has_source_family(runtime)
    {
        return None;
    }
    let rows = crate::read_state::signin_rows(state, project, runtime).unwrap_or_default();
    let catalog = wefton_feature_ports::launch_judge::pool_catalog(
        wefton_state_ports::store::RecordReader::Store(state.store()),
    );
    let reading = rows
        .iter()
        .filter(|r| {
            wefton_contracts::model_ids::SeatPool::reading_covers_hold(
                runtime,
                r.quota.model_scope.as_deref(),
                &catalog,
                hold.pool(),
                hold.quota_group(),
            )
        })
        .max_by_key(|r| {
            (
                r.remaining_percent == Some(0.0),
                r.reset_at_utc,
                r.observed_at_utc,
            )
        });
    Some(hint(project, runtime, reading, now))
}
