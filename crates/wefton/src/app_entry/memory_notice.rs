//! One notice per launch, even when the watcher and the closer both see it.
//! Only the live supervisor and the check holder supply evidence here. Files
//! left in an agent's workspace and numerical exit codes are never evidence.
use crate::space_inventory::{LAUNCHES, format_bytes};
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::leader_inbox::{self, Notice};
use wefton_state_ports::store::{AuditedChange, InsertRecord, StatePorts};

const LAST_BANNER: &str = "memory-banner";
const QUIET_MS: u64 = 60_000;

pub(super) fn report(
    state: &dyn StatePorts,
    project: &str,
    launch: &str,
    at_ms: u64,
) -> Result<(), WeftonError> {
    deliver(state, project, launch, at_ms, desktop)
}

pub(super) fn deliver(
    state: &dyn StatePorts,
    project: &str,
    launch: &str,
    at_ms: u64,
    show: impl FnOnce(&str),
) -> Result<(), WeftonError> {
    let store = state.project_store(project)?;
    // As in leader_inbox::tell, rebuild a conflicting batch at most
    // eight times. A concurrent winner leaves no transaction to commit.
    let mut attempts = 8;
    loop {
        attempts -= 1;
        let Some(mut row) = store.get(LAUNCHES, launch)? else {
            return Ok(());
        };
        if row.fields.contains_key("memoryNoticeAtMs") {
            return Ok(());
        }
        let (
            Some(JsonValue::String(space)),
            Some(JsonValue::String(tree)),
            Some(JsonValue::Number(bytes)),
        ) = (
            row.fields.get("spaceId"),
            row.fields.get("treeId"),
            row.fields.get("memoryBytes"),
        )
        else {
            return Ok(());
        };
        let Some(bytes) = bytes.as_u64().filter(|n| *n > 0) else {
            return Ok(());
        };
        let activity = if tree.starts_with("check-") {
            "check"
        } else {
            "turn"
        };
        let name = if space.len() <= 128
            && space
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            space
        } else {
            "the agent"
        };
        let text = format!(
            "The system stopped a program in {name}'s {activity} for lack of memory ({} requested), so retry with fewer parallel jobs or raise the memory limit.",
            format_bytes(bytes)
        );
        let notice = Notice {
            id: format!("memory-{launch}"),
            kind: "memory_kill".into(),
            agent: space.clone(),
            text: text.clone(),
            at_ms,
        };
        let stamped = JsonValue::Number(JsonNumber::from_u64(at_ms));
        row.fields
            .insert("memoryNoticeAtMs".into(), stamped.clone());
        let mut changes = vec![
            AuditedChange::Replace {
                collection: LAUNCHES.into(),
                record: row,
            },
            leader_inbox::enqueue(store, project, notice)?,
        ];
        // A burst of independent checks can fill the office queue but must
        // never queue a burst of popups. Reserve the slot in the same batch.
        let last = store.get(LAST_BANNER, project)?;
        let banner = !matches!(last.as_ref().and_then(|row| row.fields.get("atMs")),
            Some(JsonValue::Number(n)) if n.as_u64().is_some_and(|t| at_ms.saturating_sub(t) < QUIET_MS));
        if banner {
            changes.push(match last {
                Some(mut row) => {
                    row.fields.insert("atMs".into(), stamped);
                    AuditedChange::Replace {
                        collection: LAST_BANNER.into(),
                        record: row,
                    }
                }
                None => AuditedChange::Insert {
                    collection: LAST_BANNER.into(),
                    record: InsertRecord {
                        id: project.into(),
                        fields: [("atMs".into(), stamped)].into(),
                    },
                },
            });
        }
        match store.commit_batch(&changes) {
            Err(error)
                if error.code == wefton_foundation::core_error::ErrorCode::Conflict
                    && attempts > 0 =>
            {
                continue;
            }
            Err(error) => return Err(error),
            Ok(_) => {}
        }
        wefton_foundation::eprintln_clean!("{text}");
        if banner {
            show(&text);
        }
        return Ok(());
    }
}

pub(super) fn notices_enabled(setting: Option<&str>) -> bool {
    !matches!(setting, Some("0" | "off" | "false" | "no"))
}

/// Do not activate a notification service on a headless machine. The
/// session's notification daemon applies its own do-not-disturb preference.
fn desktop(text: &str) {
    use std::time::Duration;
    use wefton_process::bounded::{BoundedSpec, BoundedStdin, run_bounded};
    if cfg!(test) || !notices_enabled(std::env::var("WEFTON_DESKTOP_NOTICES").ok().as_deref()) {
        return;
    }
    // SAFETY: geteuid only reads the effective user id.
    #[allow(unsafe_code)]
    let runtime = format!("/run/user/{}", unsafe { libc::geteuid() });
    if !std::path::Path::new(&runtime).join("bus").exists() {
        return;
    }
    let call = |args: &[&str]| {
        let out = run_bounded(BoundedSpec {
            program: "/usr/bin/gdbus".into(),
            args: ["call", "--session", "--timeout", "1"]
                .into_iter()
                .chain(args.iter().copied())
                .map(str::to_owned)
                .collect(),
            env: [
                ("XDG_RUNTIME_DIR".into(), runtime.clone()),
                (
                    "DBUS_SESSION_BUS_ADDRESS".into(),
                    format!("unix:path={runtime}/bus"),
                ),
            ]
            .into(),
            cwd: "/".into(),
            stdin: BoundedStdin::Null,
            timeout: Duration::from_millis(1250),
            cleanup: Duration::from_millis(250),
            max_output: 4096,
            stdout_cap: 1024,
            stderr_cap: 1024,
            appcontainer_sid: None,
        });
        (!out.timed_out && out.exit_code() == Some(0)).then_some(out.stdout)
    };
    notify_session(text, call);
}

fn notify_session(text: &str, mut call: impl FnMut(&[&str]) -> Option<Vec<u8>>) {
    const SERVICE: &str = "org.freedesktop.Notifications";
    if call(&[
        "--dest",
        "org.freedesktop.DBus",
        "--object-path",
        "/org/freedesktop/DBus",
        "--method",
        "org.freedesktop.DBus.NameHasOwner",
        SERVICE,
    ])
    .as_deref()
        == Some(b"(true,)\n")
    {
        let _ = call(&[
            "--dest",
            SERVICE,
            "--object-path",
            "/org/freedesktop/Notifications",
            "--method",
            "org.freedesktop.Notifications.Notify",
            "Wefton",
            "0",
            "",
            "Wefton",
            text,
            "[]",
            "{'transient': <true>}",
            "8000",
        ]);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn memory_notice_only_uses_a_running_desktop_service_and_preserves_the_sentence() {
        let body = "The system stopped a program in the agent's turn for lack of memory (64 MiB requested), so retry with fewer parallel jobs or raise the memory limit.";
        for available in [false, true] {
            let mut shown = 0;
            super::notify_session(body, |args| {
                if args[5] == "org.freedesktop.DBus.NameHasOwner" {
                    return Some(format!("({available},)\n").into_bytes());
                }
                assert_eq!(args[5], "org.freedesktop.Notifications.Notify");
                assert_eq!(args[10], body);
                shown += 1;
                None
            });
            assert_eq!(shown, usize::from(available));
        }
    }
}
