use std::path::Path;
use std::time::{Duration, SystemTime};
use wefton_contracts::stall_zero::{ProjectEventKind, WatchdogHookV1};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_process::bounded::{BoundedCleanup, BoundedSpec, BoundedStdin, run_bounded};
use wefton_state_ports::stall_zero::{DispatchLedger, WATCHDOG_HOOK, decode, insert, replace};
use wefton_state_ports::store::StorePort;

pub(super) fn notify(
    store: &dyn StorePort,
    project: &str,
    now: SystemTime,
) -> Result<(), WeftonError> {
    let Some(command) = std::env::var_os("WEFTON_WATCHDOG_ALERT_HOOK") else {
        return Ok(());
    };
    let at = u64::try_from(
        now.duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX);
    let row = store.get(WATCHDOG_HOOK, project)?;
    let mut delivery = row
        .as_ref()
        .map(decode::<WatchdogHookV1>)
        .transpose()?
        .unwrap_or_default();
    if delivery.retry_after > at {
        return Ok(());
    }
    let ledger = DispatchLedger::new(store, project);
    let Some(event) = ledger
        .read_events(
            delivery.delivered_through,
            ledger.event_head()?,
            "system:watchdog",
            true,
        )?
        .into_iter()
        .find(|event| event.kind == ProjectEventKind::OwnerEscalation)
    else {
        return Ok(());
    };
    delivery.retry_after = at.saturating_add(10_000);
    let claim = match row {
        Some(row) => replace(WATCHDOG_HOOK, &row, &delivery)?,
        None => insert(WATCHDOG_HOOK, project, &delivery)?,
    };
    if let Err(err) = store.commit_batch(&[claim]) {
        return if err.code == ErrorCode::Conflict {
            Ok(())
        } else {
            Err(err)
        };
    }
    let Some(row) = store.get(WATCHDOG_HOOK, project)? else {
        return Ok(());
    };
    if decode::<WatchdogHookV1>(&row)? != delivery {
        return Ok(());
    }
    let ok = command
        .to_str()
        .filter(|p| Path::new(p).is_absolute())
        .is_some_and(|program| {
            let outcome = run_bounded(BoundedSpec {
                program: program.into(),
                args: vec![project.into(), event.event_id.clone()],
                env: Default::default(),
                cwd: Default::default(),
                stdin: BoundedStdin::Null,
                timeout: Duration::from_millis(800),
                cleanup: Duration::from_millis(200),
                max_output: 0,
                stdout_cap: 0,
                stderr_cap: 0,
                appcontainer_sid: None,
            });
            outcome.exit_code() == Some(0) && outcome.cleanup == BoundedCleanup::VerifiedDead
        });
    if ok {
        delivery.delivered_through = event.project_seq;
        delivery.retry_after = 0;
        delivery.failed_event = None;
    } else {
        delivery.failed_event = Some(event.event_id);
    }
    match store.commit_batch(&[replace(WATCHDOG_HOOK, &row, &delivery)?]) {
        Err(error) if error.code == ErrorCode::Conflict => Ok(()),
        other => other.map(|_| ()),
    }
}
