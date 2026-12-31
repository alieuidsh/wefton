use crate::n01_commands::shared::{Flags, failure, inputs_of, io_failure, with_services};
use std::io::Write;
use std::time::{Duration, UNIX_EPOCH};
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

/// The human arm of the clear needs the one person question; the
/// leader arm is decided by the lease check. A made-up
/// `human:<name>` over MCP, a channel, a binding, or a sandbox
/// never clears a hold.
fn human_arm_admitted(actor: &str, context: &GlobalContext) -> bool {
    if !wefton_policy_rules::rbac::is_human_principal(actor) {
        return true;
    }
    wefton_cli::person::admit_person(Some(actor), context.data_source == "worker-cli").is_ok()
}

pub fn run(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(
        args.get(1..).unwrap_or_default(),
        wefton_feature_ports::commands::flags::RUNTIME_HOLD_CLEAR,
    )?;
    if flags.words.as_slice() != ["clear"] {
        return Err(failure(
            ErrorCode::InvalidInput,
            "Use runtime-hold clear --pool ID [--group ID] [--project ID] --actor agent:<leader>|human:<name> / 請使用 runtime-hold clear --pool ID [--group ID] [--project ID] --actor agent:<負責人>|human:<名稱>",
            "usage_error",
        ));
    }
    let actor = flags.value("actor").ok_or_else(|| {
        failure(
            ErrorCode::InvalidInput,
            "Actor required / 需要操作者",
            "usage_error",
        )
    })?;
    // Only the top authority clears a hold; refuse before any service is
    // opened, so a refused clear writes nothing. A failure hold names no
    // project, so a clear without --project is a global act: any sitting
    // leader passes. One project's pacing stays project-scoped.
    let project = flags.value("project");
    let caller = wefton_cli::sandbox_role::answer();
    if context.data_source == "worker-cli"
        || caller.place != wefton_cli::sandbox_role::SandboxPlace::Outside
        || (project.is_some() && caller.evidence.is_some())
    {
        return Err(failure(
            ErrorCode::Forbidden,
            "Run this on the host, not inside a sandbox / 請在主機上執行，不是沙盒內",
            "runtime_hold_in_sandbox",
        ));
    }
    if project.is_none() && flags.value("for").is_some() {
        return Err(failure(
            ErrorCode::InvalidInput,
            "--for requires --project to lift project pacing / --for 需要 --project 才能暫停專案節流",
            "usage_error",
        ));
    }
    let lasts = lift_length(flags.value("for"))?;
    if let Some(project_id) = project {
        let holder =
            crate::red_list_command::controlling_leader_ids(&context.data_dir, Some(project_id))
                .into_iter()
                .next();
        if !wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
            actor,
            leader_id: holder.as_deref(),
        }) || !human_arm_admitted(actor, context)
        {
            return Err(wefton_policy_rules::lead::leader_required(
                "runtime-hold clear",
                Some(project_id),
                holder.as_deref(),
            ));
        }
    } else {
        let holders = crate::red_list_command::controlling_leader_ids(&context.data_dir, None);
        if !wefton_policy_rules::lead::may_lead_any(actor, &holders)
            || !human_arm_admitted(actor, context)
        {
            return Err(wefton_policy_rules::lead::leader_required(
                "runtime-hold clear",
                None,
                None,
            ));
        }
    }
    let group = flags.value("group");
    let pool = flags.value("pool").ok_or_else(|| {
        failure(
            ErrorCode::InvalidInput,
            "Pool required / 需要資源池",
            "usage_error",
        )
    })?;
    // Status supplies both fields. Only the single-argument shorthand
    // uses # for a group. Otherwise it belongs to the account id.
    let (pool, group) = match group {
        Some(group) => (pool, group),
        None => pool.split_once('#').unwrap_or((pool, "default")),
    };
    with_services(context, None, |set, _| {
        let (state, execution) = inputs_of(set)?;
        let now = execution
            .clock
            .now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| {
                failure(
                    ErrorCode::IntegrityFailure,
                    "Invalid clock / 時鐘無效",
                    "runtime_hold_clock_invalid",
                )
            })?;
        let now = u64::try_from(now.as_millis()).unwrap_or(u64::MAX);
        let barrier = context.data_dir.join("locks/audit-obligations.lock");
        let elapsed = execution.clock.elapsed_origin();
        let mut budget = wefton_state_ports::audit::AuditRelayBudget {
            max_clear_attempts: 3,
            max_rows: 64,
            max_steps: 512,
            max_elapsed: Duration::from_secs(10),
            rows_used: 0,
            steps_used: 0,
            cleared: 0,
            last_elapsed: Duration::ZERO,
        };
        let mut relay = || {
            wefton_state_ports::audit::relay_audit_obligations(
                state.state.as_ref(),
                &barrier,
                None,
                &wefton_foundation::redact::held_value_registry(),
                &mut budget,
                elapsed.as_ref(),
            )
        };
        let seat = wefton_contracts::model_ids::SeatPool::from_hold_pool(pool, group);
        let catalog = wefton_feature_ports::launch_judge::pool_catalog(
            wefton_state_ports::store::RecordReader::Store(state.state.store()),
        );
        let key = wefton_usage::runtime_holds::HoldKey::new(
            &seat.hold_pool(),
            &seat.model_group(&catalog),
        )
        .map_err(|_| {
            failure(
                ErrorCode::InvalidInput,
                "Invalid pool or group / 無效的資源池或群組",
                "runtime_hold_key_invalid",
            )
        })?;
        // Address a named account by its complete storage key. Looking
        // up a seat on that account also visits the account-wide default,
        // which must survive a request to lift only its model hold.
        let seat = if seat.account().is_some() {
            wefton_contracts::model_ids::SeatPool::new(
                key.pool(),
                None,
                key.seat_pool().model(),
                None,
            )
        } else {
            seat
        };
        // Everyone past the gate clears failure holds with the real actor;
        // the hold re-trips if the failure persists. The gate above verified
        // the top authority, which this layer cannot see.
        let cleared = wefton_usage::runtime_holds::clear(
            state.state.store(),
            &seat,
            now,
            actor,
            false,
            true,
            &mut relay,
        )?;
        let mut result =
            serde_json::json!({"pool": pool, "quota_group": key.quota_group(), "cleared": cleared});
        if let Some(project) = project {
            let until = UNIX_EPOCH + Duration::from_millis(now) + lasts;
            wefton_usage::pacing_compose::lift_pacing(
                state.state.as_ref(),
                project,
                pool,
                until,
                actor,
            )?;
            result["pacingLiftedUntil"] =
                wefton_usage_rules::present::quota_utc_timestamp(until).into();
            result["project"] = project.into();
        } else if !cleared {
            result["reason"] = "no failure hold is recorded for this pool; a pacing hold is lifted with --project <id> [--for 6h] / 此資源池沒有失敗暫停紀錄；配速暫停請加 --project <id> [--for 6h] 解除".into();
        }
        writeln!(out, "{result}").map_err(io_failure)?;
        Ok(ExitCode::Success)
    })
}

/// `--for`: minutes, hours or days; six hours when not given, one week at most.
fn lift_length(text: Option<&str>) -> Result<Duration, WeftonError> {
    const WEEK: u64 = 7 * 86_400;
    let Some(text) = text else {
        return Ok(Duration::from_secs(6 * 3_600));
    };
    let unit = match text.chars().last() {
        Some('m') => 60,
        Some('h') => 3_600,
        Some('d') => 86_400,
        _ => 0,
    };
    text.get(..text.len().saturating_sub(1))
        .and_then(|number| number.parse::<u64>().ok())
        .and_then(|number| number.checked_mul(unit))
        .filter(|seconds| (1..=WEEK).contains(seconds))
        .map(Duration::from_secs)
        .ok_or_else(|| {
            failure(
                ErrorCode::InvalidInput,
                "--for takes 30m, 6h or 2d, one week at most / --for 請用 30m、6h 或 2d，最長一週",
                "usage_error",
            )
        })
}
