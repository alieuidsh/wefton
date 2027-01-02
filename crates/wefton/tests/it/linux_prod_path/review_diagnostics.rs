//! Failure-only evidence collected before the runner and copies are torn down.
use super::*;
use std::io::{Read, Seek, SeekFrom};
use wefton_foundation::redact::{held_value_registry, scrub_log_event};
use wefton_foundation::retention_dir::RetentionDir;
use wefton_foundation::runtime_diag::bounded_diagnostic;
use wefton_process::bounded::{BoundedSpec, BoundedStdin, run_bounded};
use wefton_state_ports::store::Bounded;

const BYTES: u64 = 64 * 1024;

fn tail(raw: &str) -> String {
    let clean = bounded_diagnostic(raw, Some(BYTES as usize), &held_value_registry());
    let mut lines: Vec<_> = clean.lines().rev().take(60).collect();
    lines.reverse();
    lines.join("\n")
}

fn file_tail(mut file: fs::File) -> std::io::Result<String> {
    let offset = file.metadata()?.len().saturating_sub(BYTES);
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    file.take(BYTES).read_to_end(&mut bytes)?;
    // Never print a partial first line that lost its secret prefix.
    let raw = String::from_utf8_lossy(&bytes);
    Ok(tail(if offset == 0 {
        &raw
    } else {
        raw.split_once('\n').map_or("", |(_, rest)| rest)
    }))
}

fn journal(root: &Path) {
    let service = wefton_process::runner_unit::runner_service_name(root, PROJECT);
    let result = run_bounded(BoundedSpec {
        program: "/usr/bin/journalctl".into(),
        args: vec![
            format!("--user-unit={service}"),
            "--no-pager".into(),
            "--lines=60".into(),
            "--output=cat".into(),
        ],
        cwd: root.into(),
        env: [("PATH".into(), "/usr/bin:/bin".into())].into(),
        stdin: BoundedStdin::Null,
        timeout: Duration::from_secs(3),
        cleanup: Duration::from_secs(1),
        max_output: 131072,
        stdout_cap: BYTES as usize,
        stderr_cap: 4096,
        appcontainer_sid: None,
    });
    eprintln!(
        "runner journal {service} exit={:?}\n{}\n{}",
        result.exit_code(),
        tail(&String::from_utf8_lossy(&result.stdout)),
        tail(&String::from_utf8_lossy(&result.stderr))
    );
}

fn records(root: &Path) {
    let store = project_reader(root);
    let _reader = store.hold_read_connection();
    let mut have_stderr = false;
    for collection in [
        "runs",
        "host-run-records",
        "review_copy_bindings",
        "runner-control",
        "runner-wake-pauses",
        "runner-wake-failures",
        "messages",
    ] {
        let Ok(Bounded::Complete(mut rows)) = store.list_bounded(collection, &|_| true, 512, 1024)
        else {
            eprintln!("{collection}: unavailable or over fixture limit");
            continue;
        };
        rows.sort_by(|a, b| {
            a.fields
                .get("at")
                .and_then(string)
                .cmp(&b.fields.get("at").and_then(string))
        });
        let mut log = String::new();
        for mut row in rows.into_iter().rev().take(60).rev() {
            // Transport exits may have no requestMessageIds. Include every
            // recent host attempt and its stderr, even in that case.
            if let Some(JsonValue::String(stderr)) = row.fields.remove("stderrTail") {
                have_stderr = true;
                eprintln!("stand-in stderr {}\n{}", tail(&row.id), tail(&stderr));
            }
            row.fields.remove("body");
            let clean = scrub_log_event(&JsonValue::Object(row.fields), &held_value_registry());
            let line = wefton_storage::st_audit_log::canonical_json(&clean);
            log.push_str(&format!("{} {}\n", row.id, tail(&line)));
        }
        eprintln!("{collection} ({} bytes)\n{}", log.len(), tail(&log));
    }
    if !have_stderr {
        eprintln!("stand-in stderr <none recorded>");
    }
}

fn string(value: &JsonValue) -> Option<&str> {
    if let JsonValue::String(s) = value {
        Some(s)
    } else {
        None
    }
}

pub(super) fn dump(root: &Path) {
    journal(root);
    let mut have_copy = false;
    if let Ok(data) = RetentionDir::open(root) {
        if let Ok(log) = data.regular("audit.log").and_then(file_tail) {
            eprintln!("runner audit\n{log}");
        }
        if let Ok(log) = data
            .dir("logs")
            .and_then(|dir| dir.regular("early-exit-openai.codex.json"))
            .and_then(file_tail)
        {
            eprintln!("stand-in early exit\n{log}");
        }
        if let Ok(copies) = data.dir("review-copies")
            && let Ok(entries) = rustix::fs::Dir::read_from(copies.file())
        {
            for entry in entries.take(34).flatten() {
                let Ok(name) = entry.file_name().to_str() else {
                    continue;
                };
                if !name.starts_with("isolated-review-") {
                    continue;
                }
                have_copy = true;
                let log = copies
                    .dir(&format!("{name}/work/files"))
                    .and_then(|dir| dir.regular(TRACE))
                    .and_then(file_tail);
                eprintln!(
                    "turn trace {}\n{}",
                    tail(name),
                    log.as_deref().unwrap_or("<unavailable>")
                );
            }
        }
    }
    if !have_copy {
        eprintln!("turn trace <no retained review copy>");
    }
    // Keep an unavailable store from causing a second panic in Drop.
    let _ = std::panic::catch_unwind(|| records(root));
}

#[test]
fn reviewer_log_tail_masks_secrets_and_bounds_lines() {
    let root = tempfile::tempdir().unwrap();
    let data = RetentionDir::open(root.path()).unwrap();
    fs::write(
        root.path().join(TRACE),
        format!(
            "discard\n{}password='example-secret'\n",
            "line\n".repeat(59)
        ),
    )
    .unwrap();
    let log = file_tail(data.regular(TRACE).unwrap()).unwrap();
    assert_eq!(log.lines().count(), 60);
    assert!(!log.contains("discard") && !log.contains("example-secret"));
    assert!(log.contains("[redacted]"));
}
