use crate::task_lifecycle_fakes::*;
use wefton_contracts::proto_vocab::TaskState;
use wefton_foundation::core_error::JsonValue;
use wefton_messages::task_lifecycle::{
    ReportScope, WorkerReply, classify_worker_reply, close_task, complete_report_tip,
    partial_report_reply_status, report_task,
};

fn strict() -> ReportScope {
    ReportScope::strict()
}

const TIP: &str = "54be7531fe51e21bbdd15d2bcb9a40d88044a8e1";

fn complete_line(id: &str) -> String {
    format!("work finished\nTASK_REPORT {id}: COMPLETE all green tip={TIP}\n  CHECK cargo: exit 0")
}

#[test]
fn complete_tip_accepts_qualified_task_id_form() {
    let f = fx();
    let task = must_create(&f, &req(LEAD));
    let id = &task.id;
    for reply in [
        complete_line(id),
        format!("notes\nTASK_REPORT {id}: COMPLETE; done tip={TIP}"),
        format!("TASK_REPORT {id}: COMPLETE tip={}", TIP.to_uppercase()),
    ] {
        assert_eq!(
            complete_report_tip(&reply, id, strict()),
            Some(TIP.to_string()),
            "qualified reply must yield its tip: {reply:?}"
        );
        assert_eq!(
            partial_report_reply_status(&reply, id, strict()),
            None,
            "COMPLETE reply must not parse as partial: {reply:?}"
        );
    }
}

#[test]
fn complete_tip_ignores_fenced_and_check_lines() {
    let f = fx();
    let task = must_create(&f, &req(LEAD));
    let id = &task.id;
    let reply = format!(
        "```\nTASK_REPORT {id}: COMPLETE fenced tip=0000000000000000000000000000000000000000\n```\n{tail}",
        tail = complete_line(id),
    );
    assert_eq!(
        complete_report_tip(&reply, id, strict()),
        Some(TIP.to_string())
    );
}

#[test]
fn complete_tip_rejects_unqualified_writings() {
    let f = fx();
    let task = must_create(&f, &req(LEAD));
    let id = &task.id;
    for reply in [
        // Row-name form (as filed by a worker): the task column is not
        // the message task id, so it must not match this task.
        format!("work\nTASK_REPORT LNX-D24-UNKNOWN-CMD-HELP: COMPLETE finished tip={TIP}\n"),
        // COMPLETE without a tip.
        format!("work\nTASK_REPORT {id}: COMPLETE all green\n"),
        // More than one tip claim.
        format!("work\nTASK_REPORT {id}: COMPLETE done tip={TIP} tip={TIP}\n"),
        // Non-hex tip.
        format!(
            "work\nTASK_REPORT {id}: COMPLETE done tip=zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz\n"
        ),
        // Short tip.
        format!("work\nTASK_REPORT {id}: COMPLETE done tip=abc123\n"),
        // Different status word.
        format!("work\nTASK_REPORT {id}: COMPLETED done tip={TIP}\n"),
        // Partial forms belong to the partial parser.
        format!("work\nTASK_REPORT {id}: PARTIAL halfway tip={TIP}\n"),
        // Another task id.
        format!(
            "work\nTASK_REPORT task_doesnotmatch0000000000000000000000: COMPLETE done tip={TIP}\n"
        ),
    ] {
        assert_eq!(
            complete_report_tip(&reply, id, strict()),
            None,
            "unqualified reply must not yield a tip: {reply:?}"
        );
    }
    let partial = format!("work\nTASK_REPORT {id}: PARTIAL halfway\n");
    assert_eq!(
        partial_report_reply_status(&partial, id, strict()),
        Some("PARTIAL"),
        "partial parsing is unchanged"
    );
    assert_eq!(complete_report_tip(&partial, id, strict()), None);
}

#[test]
fn task_report_form_complete_marks_reported_then_closes() {
    let f = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.into());
    let task = must_create(&f, &request);
    let summary = complete_line(&task.id);
    let reported = report_task(&f.tasks, &task.id, &report_req(WORKER, &summary)).unwrap();
    assert!(matches!(reported.state, TaskState::Reported));
    assert_eq!(reported.report_revision, 1);
    assert!(!reported.blocked);
    assert_eq!(
        stored_field(&f, &task.id, "summary"),
        JsonValue::String(summary.clone())
    );
    let actions: Vec<_> = audit_events(&f)
        .into_iter()
        .filter_map(|event| match event {
            JsonValue::Object(fields) => fields.get("action").cloned(),
            _ => None,
        })
        .collect();
    assert!(actions.contains(&JsonValue::String("task.report".into())));
    assert!(!actions.contains(&JsonValue::String("task.report_partial".into())));
    must_pass(&f, &task.id);
    let closed = close_task(&f.tasks, &task.id, HUMAN, None, false).unwrap();
    assert!(matches!(closed.state, TaskState::Done));
}

const ROW: &str = "LNX-D24-UNKNOWN-CMD-HELP";

#[test]
fn classify_accepts_task_id_and_row_label_writings() {
    let f = fx();
    let task = must_create(&f, &req(LEAD));
    let id = &task.id;
    let by_id = complete_line(id);
    assert_eq!(
        classify_worker_reply(&by_id, id, None, strict()),
        WorkerReply::Complete {
            reply: by_id.clone(),
            tip: TIP.into(),
            written_label: None,
        }
    );
    let by_row =
        format!("done\nTASK_REPORT {ROW}: COMPLETE green tip={TIP}\n  CHECK cargo: exit 0");
    let description = format!("{ROW} (brief: fix the help text)");
    let expected =
        format!("done\nTASK_REPORT {id}: COMPLETE green tip={TIP}\n  CHECK cargo: exit 0");
    assert_eq!(
        classify_worker_reply(&by_row, id, Some(&description), strict()),
        WorkerReply::Complete {
            reply: expected,
            tip: TIP.into(),
            written_label: Some(ROW.into()),
        }
    );
    // The same row name is not enough when the task does not name it.
    assert_eq!(
        classify_worker_reply(
            &by_row,
            id,
            Some("another row LNX-D24-UNKNOWN-CMD-HELP-2"),
            strict()
        ),
        WorkerReply::Refused("worker_report_task_mismatch")
    );
    assert_eq!(
        classify_worker_reply(&by_row, id, None, strict()),
        WorkerReply::Refused("worker_report_task_mismatch")
    );
}

#[test]
fn classify_done_as_complete() {
    let reply = format!("TASK_REPORT task_test: DONE tip={TIP}");
    assert_eq!(
        classify_worker_reply(&reply, "task_test", None, strict()),
        WorkerReply::Complete {
            reply: format!("TASK_REPORT task_test: COMPLETE tip={TIP}"),
            tip: TIP.into(),
            written_label: None,
        }
    );
}

#[test]
fn classify_keeps_partial_and_refuses_the_rest_with_reasons() {
    let f = fx();
    let task = must_create(&f, &req(LEAD));
    let id = &task.id;
    let partial = format!("half\nTASK_REPORT {id}: PARTIAL no toolchain\n");
    assert_eq!(
        classify_worker_reply(&partial, id, None, strict()),
        WorkerReply::Partial {
            status: "PARTIAL",
            reply: partial.clone(),
            written_label: None,
        }
    );
    for (reply, reason) in [
        (
            format!("x\nTASK_REPORT {id}: COMPLETE all green\n"),
            "worker_complete_tip_missing",
        ),
        (
            format!("BLOCKER: no key\nTASK_REPORT {id}: COMPLETE tip={TIP}\n"),
            "worker_reply_blocker",
        ),
        (
            "BLOCKER: cannot continue".to_string(),
            "worker_reply_blocker",
        ),
        (
            format!("x\nTASK_REPORT {id} COMPLETE tip={TIP}\n"),
            "worker_report_malformed",
        ),
        (
            format!("x\nTASK_REPORT task_other0000: COMPLETE tip={TIP}\n"),
            "worker_report_task_mismatch",
        ),
    ] {
        assert_eq!(
            classify_worker_reply(&reply, id, None, strict()),
            WorkerReply::Refused(reason),
            "{reply:?}"
        );
    }
    assert_eq!(
        classify_worker_reply("working on it, no report yet", id, None, strict()),
        WorkerReply::NotReport
    );
}

/// Every malformed attempt at the directive, with the reason the host must record.
const MALFORMED_ATTEMPTS: [(&str, &str); 9] = [
    ("TASK_REPORT", "worker_report_malformed"),
    ("TASK_REPORT:", "worker_report_malformed"),
    ("TASK_REPORT\t", "worker_report_malformed"),
    ("TASK_REPORT   ", "worker_report_malformed"),
    (
        "task_report t1: COMPLETE tip=TIP",
        "worker_report_malformed",
    ),
    (
        "Task_Report t1: COMPLETE tip=TIP",
        "worker_report_malformed",
    ),
    ("TASK_REPORT t1:", "worker_report_status_unsupported"),
    ("TASK_REPORT t1:   ", "worker_report_status_unsupported"),
    ("TASK_REPORT t1 COMPLETE tip=TIP", "worker_report_malformed"),
];

#[test]
fn classify_audits_every_malformed_directive_attempt() {
    let f = fx();
    let task = must_create(&f, &req(LEAD));
    let id = &task.id;
    for (line, reason) in MALFORMED_ATTEMPTS {
        let line = line.replace("t1", id).replace("TIP", TIP);
        for reply in [
            format!("work done\n{line}"),
            format!("{line}\r\n"),
            format!("x\r\n{line}\r\n"),
        ] {
            assert_eq!(
                classify_worker_reply(&reply, id, None, strict()),
                WorkerReply::Refused(reason),
                "{reply:?}"
            );
        }
    }
    // A sentence that merely mentions the word is chat, as is a longer identifier.
    for chat in [
        "I will send a TASK_REPORT when done",
        "see TASK_REPORT: format in the brief",
        "TASK_REPORTS are later",
        "TASK_REPORT_X later",
    ] {
        assert_eq!(
            classify_worker_reply(chat, id, None, strict()),
            WorkerReply::NotReport,
            "{chat}"
        );
    }
}

#[test]
fn the_report_line_counts_wherever_it_stands_outside_quotes_and_code() {
    let report = format!("TASK_REPORT task_test: COMPLETE tip={TIP}");
    for reply in [
        format!("{report}\n\nDONE: parser added\nNOT DONE: none"),
        format!("work\n{report}\n```text\nTASK_REPORT task_test: PARTIAL example\n```\n"),
        format!("> TASK_REPORT task_test: PARTIAL quoted\n\n{report}\nthanks"),
        format!("{report}\nTASK_REPORT lines are read by the host."),
    ] {
        assert!(
            matches!(
                classify_worker_reply(&reply, "task_test", None, strict()),
                WorkerReply::Complete { .. }
            ),
            "{reply:?}"
        );
    }
    for reply in [
        format!("```\n{report}\n```"),
        format!("> {report}"),
        format!("> the brief says:\n{report}"),
        format!("    {report}"),
        format!("write `{report}` at the end"),
    ] {
        assert_eq!(
            classify_worker_reply(&reply, "task_test", None, strict()),
            WorkerReply::NotReport,
            "{reply:?}"
        );
    }
}

#[test]
fn a_report_may_name_its_commit_by_twelve_hex_digits_or_more() {
    let id = "task_0123456789abcdef0123456789abcdef";
    let line = |tip: &str| format!("TASK_REPORT {id}: COMPLETE tip={tip}");
    let full = "0123456789abcdef0123456789abcdef01234567";
    for tip in [&full[..12], &full[..20], full] {
        assert_eq!(
            complete_report_tip(&line(tip), id, strict()).as_deref(),
            Some(tip)
        );
    }
    for tip in [&full[..11], "0123456789abXY", &format!("{full}0")] {
        assert_eq!(complete_report_tip(&line(tip), id, strict()), None, "{tip}");
    }
}

/// One wrong character with one open task at the seat is accepted, and the
/// admitted directive is normalized to the bound task id before anything
/// else reads it: downstream sees the exact-id form.
#[test]
fn a_mistyped_id_with_one_open_task_is_normalized_to_the_bound_task() {
    let f = fx();
    let task = must_create(&f, &req(LEAD));
    let id = task.id.clone();
    let mut typo = id.clone();
    let last = typo.pop().unwrap();
    typo.push(if last == '0' { '1' } else { '0' });
    assert_ne!(typo, id);
    let scope = ReportScope {
        label_is_other_task: false,
        seat_open_tasks: 1,
    };
    let reply = format!(
        "work finished\nTASK_REPORT {typo}: COMPLETE all green tip={TIP}\n  CHECK cargo: exit 0"
    );
    match classify_worker_reply(&reply, &id, None, scope) {
        WorkerReply::Complete {
            reply: kept,
            tip,
            written_label,
        } => {
            assert_eq!(
                written_label.as_deref(),
                Some(typo.as_str()),
                "the classifier carries the label as written: {kept}"
            );
            assert_eq!(tip, TIP);
            assert!(
                kept.contains(&format!("TASK_REPORT {id}:")),
                "the admitted directive names the bound task: {kept}"
            );
            assert!(
                !kept.contains(&format!("TASK_REPORT {typo}:")),
                "the mistyped label is replaced before downstream reads it: {kept}"
            );
            assert_eq!(
                complete_report_tip(&kept, &id, ReportScope::strict()).as_deref(),
                Some(TIP),
                "the normalized reply reads like the exact id: {kept}"
            );
        }
        other => panic!("typo with one open task must be accepted, got {other:?}"),
    }
    // The same tolerance holds for a PARTIAL line, which also checks the id:
    // the admitted reply carries the bound id, so a bare PARTIAL leaves
    // the task open exactly like the exact-id form.
    let partial = format!("half\nTASK_REPORT {typo}: PARTIAL no toolchain\n");
    assert_eq!(
        partial_report_reply_status(&partial, &id, scope),
        Some("PARTIAL")
    );
    let normalized_partial = format!("half\nTASK_REPORT {id}: PARTIAL no toolchain\n");
    assert_eq!(
        classify_worker_reply(&partial, &id, None, scope),
        WorkerReply::Partial {
            status: "PARTIAL",
            reply: normalized_partial,
            written_label: Some(typo.clone()),
        }
    );
    let blocked = format!("half\nTASK_REPORT {typo}: PARTIAL BLOCKED waiting for the key\n");
    assert_eq!(
        partial_report_reply_status(&blocked, &id, scope),
        Some("PARTIAL BLOCKED")
    );
}

/// The label of another task of the project is still refused.
#[test]
fn the_id_of_another_task_is_still_refused() {
    let f = fx();
    let first = must_create(&f, &req(LEAD));
    let second = must_create(&f, &req(LEAD));
    let scope = ReportScope {
        label_is_other_task: true,
        seat_open_tasks: 1,
    };
    let reply = format!("work\nTASK_REPORT {}: COMPLETE done tip={TIP}\n", second.id);
    assert_eq!(
        classify_worker_reply(&reply, &first.id, None, scope),
        WorkerReply::Refused("worker_report_task_mismatch")
    );
    assert_eq!(
        complete_report_tip(&reply, &first.id, scope),
        None,
        "no tip is read across tasks"
    );
    let partial = format!("half\nTASK_REPORT {}: PARTIAL halfway\n", second.id);
    assert_eq!(
        partial_report_reply_status(&partial, &first.id, scope),
        None
    );
    assert_eq!(
        classify_worker_reply(&partial, &first.id, None, scope),
        WorkerReply::Refused("worker_report_task_mismatch")
    );
}

/// A row named in the brief takes precedence over typo correction, even
/// when the row name is itself an existing task id.
#[test]
fn a_row_label_stays_as_on_main_even_when_it_names_another_task() {
    let f = fx();
    let first = must_create(&f, &req(LEAD));
    let second = must_create(&f, &req(LEAD));
    let other = second.id.clone();
    let description = format!("Coordinate with {other}, then finish.");
    let scope = ReportScope {
        label_is_other_task: true,
        seat_open_tasks: 1,
    };
    let reply = format!("work\nTASK_REPORT {other}: COMPLETE done tip={TIP}\n");
    match classify_worker_reply(&reply, &first.id, Some(&description), scope) {
        WorkerReply::Complete {
            tip, written_label, ..
        } => {
            assert_eq!(tip, TIP);
            assert_eq!(written_label.as_deref(), Some(other.as_str()));
        }
        other => panic!("a row label stays as on main, got {other:?}"),
    }
    assert_eq!(
        complete_report_tip(&reply, &first.id, scope),
        None,
        "the tip helper reads the exact id or a typo, never a row label"
    );
    let partial = format!("half\nTASK_REPORT {other}: PARTIAL halfway\n");
    assert!(
        matches!(
            classify_worker_reply(&partial, &first.id, Some(&description), scope),
            WorkerReply::Partial { .. }
        ),
        "a row PARTIAL stays as on main"
    );
}

/// Two open tasks at the seat are still refused, even for a non-task label.
#[test]
fn two_open_tasks_at_the_seat_are_still_refused() {
    let f = fx();
    let task = must_create(&f, &req(LEAD));
    let id = &task.id;
    let mut typo = id.clone();
    let last = typo.pop().unwrap();
    typo.push(if last == '0' { '1' } else { '0' });
    let scope = ReportScope {
        label_is_other_task: false,
        seat_open_tasks: 2,
    };
    let reply = format!("work\nTASK_REPORT {typo}: COMPLETE done tip={TIP}\n");
    assert_eq!(
        classify_worker_reply(&reply, id, None, scope),
        WorkerReply::Refused("worker_report_task_mismatch")
    );
    assert_eq!(complete_report_tip(&reply, id, scope), None);
    let partial = format!("half\nTASK_REPORT {typo}: PARTIAL halfway\n");
    assert_eq!(partial_report_reply_status(&partial, id, scope), None);
    assert_eq!(
        classify_worker_reply(&partial, id, None, scope),
        WorkerReply::Refused("worker_report_task_mismatch")
    );
}

/// The whole way a real turn goes: from the reply text to the stored task
/// state. The admitted directive is stored normalized to the bound task id,
/// so downstream reads the exact-id form.
#[test]
fn a_mistyped_complete_goes_from_reply_text_to_reported_state() {
    let f = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.into());
    let task = must_create(&f, &request);
    let id = task.id.clone();
    let mut typo = id.clone();
    let last = typo.pop().unwrap();
    typo.push(if last == '0' { '1' } else { '0' });
    let scope = ReportScope {
        label_is_other_task: false,
        seat_open_tasks: 1,
    };
    let reply = format!(
        "work finished\nTASK_REPORT {typo}: COMPLETE all green tip={TIP}\n  CHECK cargo: exit 0"
    );
    let admitted = match classify_worker_reply(&reply, &id, None, scope) {
        WorkerReply::Complete { reply, tip, .. } => {
            assert_eq!(tip, TIP);
            reply
        }
        other => panic!("typo must classify as complete, got {other:?}"),
    };
    let reported = report_task(&f.tasks, &id, &report_req(WORKER, &admitted)).unwrap();
    assert!(matches!(reported.state, TaskState::Reported));
    let stored = stored_field(&f, &id, "summary");
    let JsonValue::String(summary) = stored else {
        panic!("missing stored summary");
    };
    assert!(
        summary.contains(&format!("TASK_REPORT {id}:")),
        "the stored report names the bound task: {summary}"
    );
    assert!(
        !summary.contains(&format!("TASK_REPORT {typo}:")),
        "the mistyped label is replaced before downstream reads it: {summary}"
    );
    let texts: Vec<String> = audit_events(&f)
        .into_iter()
        .filter_map(|event| match event {
            JsonValue::Object(fields) => {
                if fields.get("action") == Some(&JsonValue::String("task.report".into())) {
                    Some(format!("{fields:?}"))
                } else {
                    None
                }
            }
            _ => None,
        })
        .collect();
    assert!(
        !texts.is_empty(),
        "a task.report audit event is recorded for the accepted typo"
    );
    // The refused-report guidance names the bound task and never repeats the typo.
    let (en, _) =
        wefton_messages::wait_events::report_refused_next_step(&id, "worker_report_task_mismatch");
    assert!(
        !en.contains(&typo),
        "the next step never repeats the typo: {en}"
    );
    assert!(
        en.contains(&format!("TASK_REPORT {id}: <STATUS>")),
        "the next step names the assigned task: {en}"
    );
}

fn flip_last(id: &str) -> String {
    let mut typo = id.to_string();
    let last = typo.pop().unwrap();
    typo.push(if last == '0' { '1' } else { '0' });
    typo
}

fn missing_last(id: &str) -> String {
    id[..id.len() - 1].to_string()
}

fn doubled_last(id: &str) -> String {
    format!("{id}{}", id.chars().last().unwrap())
}

fn swapped_hex(id: &str) -> String {
    let bytes = id.as_bytes();
    for at in 5..bytes.len() - 1 {
        if bytes[at] != bytes[at + 1] {
            let mut out = bytes.to_vec();
            out.swap(at, at + 1);
            return String::from_utf8(out).unwrap();
        }
    }
    panic!("no swappable pair in {id}");
}

fn two_flips(id: &str) -> String {
    let mut bytes = id.as_bytes().to_vec();
    for at in [10usize, 20usize] {
        bytes[at] = if bytes[at] == b'0' { b'1' } else { b'0' };
    }
    String::from_utf8(bytes).unwrap()
}

/// The typo table for a real turn's classifier: labels x open tasks (0, 1,
/// 2 via the scope) x COMPLETE, PARTIAL, BLOCKED. Exact, blank and row stay
/// as on main (accepted whatever the seat holds); a one-character typo
/// (changed, missing, doubled, swapped) is accepted only with exactly one
/// open task and no other task; everything else is refused with main's
/// reason.
#[test]
fn typo_table_over_labels_open_tasks_and_statuses() {
    const ROW: &str = "LNX-D24-UNKNOWN-CMD-HELP";
    let f = fx();
    let bound = must_create(&f, &req(LEAD)).id;
    let other = must_create(&f, &req(LEAD)).id;
    let changed = flip_last(&bound);
    let missing = missing_last(&bound);
    let doubled = doubled_last(&bound);
    let swapped = swapped_hex(&bound);
    let two = two_flips(&bound);
    assert_ne!(changed, bound);
    assert_ne!(missing, bound);
    assert_ne!(doubled, bound);
    assert_ne!(swapped, bound);
    assert_ne!(two, bound);
    let row_description = format!("{ROW} (brief: fix the help text)");
    for open in [0usize, 1usize, 2usize] {
        for (label, is_other, description) in [
            (bound.clone(), false, None),
            (changed.clone(), false, None),
            (missing.clone(), false, None),
            (doubled.clone(), false, None),
            (swapped.clone(), false, None),
            (two.clone(), false, None),
            ("other-row".to_string(), false, None),
            ("task_short".to_string(), false, None),
            (other.clone(), true, None),
            (ROW.to_string(), false, Some(row_description.clone())),
        ] {
            let scope = ReportScope {
                label_is_other_task: is_other,
                seat_open_tasks: open,
            };
            let desc = description.as_deref();
            for (kind, reply) in [
                (
                    "COMPLETE",
                    format!("work\nTASK_REPORT {label}: COMPLETE done tip={TIP}\n"),
                ),
                (
                    "PARTIAL",
                    format!("half\nTASK_REPORT {label}: PARTIAL halfway\n"),
                ),
                (
                    "BLOCKED",
                    format!("half\nTASK_REPORT {label}: PARTIAL BLOCKED waiting\n"),
                ),
            ] {
                let got = classify_worker_reply(&reply, &bound, desc, scope);
                let expect_accept = if label == bound || label == ROW {
                    true
                } else if [
                    changed.clone(),
                    missing.clone(),
                    doubled.clone(),
                    swapped.clone(),
                ]
                .contains(&label)
                {
                    open == 1 && !is_other
                } else {
                    false
                };
                if expect_accept {
                    assert!(
                        matches!(
                            got,
                            WorkerReply::Complete { .. } | WorkerReply::Partial { .. }
                        ),
                        "{kind} {label:?} with {open} open must be accepted, got {got:?}"
                    );
                } else {
                    assert_eq!(
                        got,
                        WorkerReply::Refused("worker_report_task_mismatch"),
                        "{kind} {label:?} with {open} open must be refused"
                    );
                }
            }
        }
        let scope = ReportScope {
            label_is_other_task: false,
            seat_open_tasks: open,
        };
        for (kind, reply) in [
            (
                "COMPLETE",
                format!("work\nTASK_REPORT: COMPLETE done tip={TIP}\n"),
            ),
            (
                "PARTIAL",
                "half\nTASK_REPORT: PARTIAL halfway\n".to_string(),
            ),
            (
                "BLOCKED",
                "half\nTASK_REPORT: PARTIAL BLOCKED waiting\n".to_string(),
            ),
        ] {
            assert!(
                matches!(
                    classify_worker_reply(&reply, &bound, None, scope),
                    WorkerReply::Complete { .. } | WorkerReply::Partial { .. }
                ),
                "blank {kind} with {open} open stays as on main"
            );
        }
        for trailing in [
            format!("{bound} "),
            format!("{bound}\t"),
            format!("{changed} "),
            format!("{changed}\t"),
        ] {
            let scope = ReportScope {
                label_is_other_task: false,
                seat_open_tasks: open,
            };
            for (kind, reply) in [
                (
                    "COMPLETE",
                    format!("work\nTASK_REPORT {trailing}: COMPLETE done tip={TIP}\n"),
                ),
                (
                    "PARTIAL",
                    format!("half\nTASK_REPORT {trailing}: PARTIAL halfway\n"),
                ),
            ] {
                assert_eq!(
                    classify_worker_reply(&reply, &bound, None, scope),
                    WorkerReply::Refused("worker_report_task_mismatch"),
                    "{kind} trailing {trailing:?} with {open} open must be refused"
                );
            }
        }
    }
}

fn seed_project(fx: &Fx, project: &str) {
    use wefton_state_ports::store::InsertRecord;
    use wefton_state_ports::store::StatePorts;
    let _ = fx.state.store().insert(
        "projects",
        &InsertRecord {
            id: project.into(),
            fields: std::collections::BTreeMap::new(),
        },
    );
}

fn must_create_in(
    fx: &Fx,
    project: &str,
    actor: &str,
    assignee: Option<&str>,
) -> wefton_messages::task_lifecycle::TaskRecord {
    let mut request = req(actor);
    request.project_id = project.into();
    request.assignee_agent_id = assignee.map(str::to_string);
    must_create(fx, &request)
}

/// `task report` (the lifecycle report path the CLI calls) books a
/// one-character typo when the seat holds exactly one open task: the stored
/// summary is normalized to the bound id and the audit keeps the label as
/// written. Exact and blank stay as on main. Refusals for two changes, other
/// forms, trailing blanks and other tasks are decided by the same
/// form/distance/seat/global rule as a real turn (see the classifier table);
/// when the seat has no worktree the guard cannot verify a COMPLETE claim,
/// so refusal cases are covered there and through a real turn, not here.
#[test]
fn typo_table_through_task_report() {
    for open in [1usize, 2usize] {
        for name in ["exact", "changed", "missing", "doubled", "swapped"] {
            for status in ["COMPLETE", "PARTIAL", "BLOCKED"] {
                let f = fx();
                seed_project(&f, PROJECT);
                let bound = must_create_in(&f, PROJECT, LEAD, Some(WORKER_ID)).id;
                if open == 2 {
                    must_create_in(&f, PROJECT, LEAD, Some(WORKER_ID));
                }
                let label = match name {
                    "exact" => bound.clone(),
                    "changed" => flip_last(&bound),
                    "missing" => missing_last(&bound),
                    "doubled" => doubled_last(&bound),
                    _ => swapped_hex(&bound),
                };
                let summary = match status {
                    "COMPLETE" => {
                        format!("work\nTASK_REPORT {label}: COMPLETE done tip={TIP}\n")
                    }
                    "PARTIAL" => format!("half\nTASK_REPORT {label}: PARTIAL halfway\n"),
                    _ => format!("half\nTASK_REPORT {label}: PARTIAL BLOCKED waiting\n"),
                };
                let got = report_task(&f.tasks, &bound, &report_req(WORKER, &summary));
                if name == "exact" {
                    assert!(
                        got.is_ok(),
                        "{status} exact with {open} open stays as on main: {got:?}"
                    );
                    continue;
                }
                if open != 1 {
                    assert!(
                        !audit_events(&f)
                            .iter()
                            .any(|event| format!("{event:?}").contains("writtenLabel"))
                    );
                    assert_eq!(got.unwrap().summary.as_deref(), Some(summary.as_str()));
                    continue;
                }
                assert!(
                    got.is_ok(),
                    "{status} {name} {label:?} with one open must be booked: {got:?}"
                );
                if status == "COMPLETE" {
                    assert!(matches!(got.unwrap().state, TaskState::Reported));
                }
                let stored = stored_field(
                    &f,
                    &bound,
                    if status == "COMPLETE" {
                        "summary"
                    } else {
                        "partialReport"
                    },
                );
                let text = format!("{stored:?}");
                assert!(
                    text.contains(&format!("TASK_REPORT {bound}:")),
                    "{status} {name} stores the bound id: {text}"
                );
                assert!(
                    !text.contains(&format!("TASK_REPORT {label}:")),
                    "{status} {name} replaces the typo before storing: {text}"
                );
                let audits = audit_events(&f);
                let found = audits.iter().any(|event| {
                    let text = format!("{event:?}");
                    text.contains(&label)
                        && (text.contains("task.report") || text.contains("task.report_partial"))
                });
                assert!(found, "{status} {name} audit keeps {label:?}: {audits:?}");
            }
        }
        for status in ["COMPLETE", "PARTIAL", "BLOCKED"] {
            let summary = match status {
                "COMPLETE" => format!("work\nTASK_REPORT: COMPLETE done tip={TIP}\n"),
                "PARTIAL" => "half\nTASK_REPORT: PARTIAL halfway\n".to_string(),
                _ => "half\nTASK_REPORT: PARTIAL BLOCKED waiting\n".to_string(),
            };
            let f = fx();
            seed_project(&f, PROJECT);
            let bound = must_create_in(&f, PROJECT, LEAD, Some(WORKER_ID)).id;
            if open == 2 {
                must_create_in(&f, PROJECT, LEAD, Some(WORKER_ID));
            }
            let got = report_task(&f.tasks, &bound, &report_req(WORKER, &summary));
            assert!(
                got.is_ok(),
                "blank {status} with {open} open stays as on main: {got:?}"
            );
        }
    }
    for status in ["COMPLETE", "PARTIAL", "BLOCKED"] {
        for name in ["exact", "changed", "blank"] {
            let f = fx();
            seed_project(&f, PROJECT);
            let bound = must_create_in(&f, PROJECT, LEAD, Some(WORKER_ID)).id;
            set_state(&f, &bound, "DONE");
            let label = match name {
                "exact" => bound.clone(),
                "changed" => flip_last(&bound),
                _ => String::new(),
            };
            let summary = if name == "blank" {
                match status {
                    "COMPLETE" => format!("work\nTASK_REPORT: COMPLETE done tip={TIP}\n"),
                    "PARTIAL" => "half\nTASK_REPORT: PARTIAL halfway\n".to_string(),
                    _ => "half\nTASK_REPORT: PARTIAL BLOCKED waiting\n".to_string(),
                }
            } else {
                match status {
                    "COMPLETE" => {
                        format!("work\nTASK_REPORT {label}: COMPLETE done tip={TIP}\n")
                    }
                    "PARTIAL" => format!("half\nTASK_REPORT {label}: PARTIAL halfway\n"),
                    _ => format!("half\nTASK_REPORT {label}: PARTIAL BLOCKED waiting\n"),
                }
            };
            let got = report_task(&f.tasks, &bound, &report_req(WORKER, &summary));
            assert!(
                got.is_err(),
                "{status} {name} with a closed bound is refused"
            );
        }
    }
}

/// The audit keeps the label as written, blanks too: redacted and bounded
/// to 128 characters, never trimmed.
#[test]
fn audit_keeps_the_written_label_with_blanks() {
    for status in ["COMPLETE", "PARTIAL", "BLOCKED"] {
        let f = fx();
        seed_project(&f, PROJECT);
        let bound = must_create_in(&f, PROJECT, LEAD, Some(WORKER_ID)).id;
        let summary = match status {
            "COMPLETE" => format!("work\nTASK_REPORT {bound}: COMPLETE done tip={TIP}\n"),
            "PARTIAL" => format!("half\nTASK_REPORT {bound}: PARTIAL halfway\n"),
            _ => format!("half\nTASK_REPORT {bound}: PARTIAL BLOCKED waiting\n"),
        };
        let written = "  task_typo_with_blanks\t";
        let mut request = report_req(WORKER, &summary);
        request.written_label = Some(written.to_string());
        let got = report_task(&f.tasks, &bound, &request);
        assert!(got.is_ok(), "{status} exact with a label books: {got:?}");
        let audits = audit_events(&f);
        let found = audits.iter().any(|event| match event {
            JsonValue::Object(fields) => match (fields.get("action"), fields.get("data")) {
                (Some(JsonValue::String(action)), Some(JsonValue::Object(data)))
                    if action == "task.report" || action == "task.report_partial" =>
                {
                    data.get("writtenLabel") == Some(&JsonValue::String(written.to_string()))
                }
                _ => false,
            },
            _ => false,
        });
        assert!(
            found,
            "{status} audit keeps {written:?} with blanks: {audits:?}"
        );
        let long = format!("task_{}", "x".repeat(200));
        let f = fx();
        seed_project(&f, PROJECT);
        let bound = must_create_in(&f, PROJECT, LEAD, Some(WORKER_ID)).id;
        let summary = match status {
            "COMPLETE" => format!("work\nTASK_REPORT {bound}: COMPLETE done tip={TIP}\n"),
            "PARTIAL" => format!("half\nTASK_REPORT {bound}: PARTIAL halfway\n"),
            _ => format!("half\nTASK_REPORT {bound}: PARTIAL BLOCKED waiting\n"),
        };
        let mut request = report_req(WORKER, &summary);
        request.written_label = Some(long.clone());
        let got = report_task(&f.tasks, &bound, &request);
        assert!(got.is_ok(), "{status} exact with a long label books");
        let audits = audit_events(&f);
        let kept = format!("{audits:?}");
        assert!(
            kept.contains(&long[..128]),
            "{status} audit keeps the first 128 characters"
        );
        assert!(
            !kept.contains(&long),
            "{status} audit bounds the label to 128 characters"
        );
    }
}

// ===== Killer and gap-fill tests (review handover) =====

fn breakp1_scope() -> ReportScope {
    ReportScope {
        label_is_other_task: false,
        seat_open_tasks: 1,
    }
}

#[test]
fn breakp1_every_single_typo_position_is_accepted() {
    let bound = "task_0123456789abcdef0123456789abcdef";
    assert_eq!(bound.len(), 37);
    let mut labels: Vec<(String, String)> = Vec::new();
    // substitution at every position (keep task_ prefix intact: pos 0..4 break
    // the prefix and must be refused; record them separately)
    for at in 0..bound.len() {
        let mut b = bound.as_bytes().to_vec();
        b[at] = if b[at] == b'0' { b'1' } else { b'0' };
        labels.push((format!("sub@{at}"), String::from_utf8(b).unwrap()));
    }
    // deletion at every position
    for at in 0..bound.len() {
        let mut s = bound.to_string();
        s.remove(at);
        labels.push((format!("del@{at}"), s));
    }
    // doubling at every position
    for at in 0..bound.len() {
        let mut s = bound.to_string();
        let c = s.as_bytes()[at] as char;
        s.insert(at, c);
        labels.push((format!("dup@{at}"), s));
    }
    // swap of every adjacent pair
    for at in 0..bound.len() - 1 {
        let mut b = bound.as_bytes().to_vec();
        b.swap(at, at + 1);
        labels.push((format!("swap@{at}"), String::from_utf8(b).unwrap()));
    }
    for (name, label) in &labels {
        let reply = format!("work\nTASK_REPORT {label}: COMPLETE done tip={TIP}\n");
        let got = classify_worker_reply(&reply, bound, None, breakp1_scope());
        let prefix_intact = label.starts_with("task_");
        if prefix_intact {
            assert!(
                matches!(got, WorkerReply::Complete { .. }),
                "{name} {label:?} must be accepted, got {got:?}"
            );
        } else {
            assert_eq!(
                got,
                WorkerReply::Refused("worker_report_task_mismatch"),
                "{name} {label:?} breaks the prefix and must be refused"
            );
        }
    }
}

#[test]
fn breakp1_double_typos_are_refused() {
    let bound = "task_0123456789abcdef0123456789abcdef";
    let mut labels: Vec<(String, String)> = Vec::new();
    // two substitutions (non-adjacent-or-equal pairs only: flipping two
    // adjacent differing bits is exactly one swap, not two typos)
    for (a, b) in [(5usize, 7usize), (5, 36), (10, 20), (35, 36)] {
        let mut v = bound.as_bytes().to_vec();
        for at in [a, b] {
            v[at] = if v[at] == b'0' { b'1' } else { b'0' };
        }
        labels.push((format!("sub2@{a},{b}"), String::from_utf8(v).unwrap()));
    }
    // substitution + deletion
    let mut v = bound.as_bytes().to_vec();
    v[10] = if v[10] == b'0' { b'1' } else { b'0' };
    let mut s = String::from_utf8(v).unwrap();
    s.remove(20);
    labels.push(("sub+del".to_string(), s));
    // substitution + doubling
    let mut v = bound.as_bytes().to_vec();
    v[10] = if v[10] == b'0' { b'1' } else { b'0' };
    let mut s = String::from_utf8(v).unwrap();
    let c = s.as_bytes()[20] as char;
    s.insert(20, c);
    labels.push(("sub+dup".to_string(), s));
    // arbitrary insertion (extra char that duplicates nothing)
    for extra in ['z', '!', 'g'] {
        let mut s = bound.to_string();
        s.insert(10, extra);
        labels.push((format!("ins{extra:?}"), s));
    }
    // trailing extra char (not a doubling)
    labels.push(("textra".to_string(), format!("{bound}z")));
    // two missing
    labels.push(("del2".to_string(), bound[..bound.len() - 2].to_string()));
    // two swapped pairs
    let mut v = bound.as_bytes().to_vec();
    v.swap(5, 6);
    v.swap(10, 11);
    labels.push(("swap2".to_string(), String::from_utf8(v).unwrap()));
    // swap of non-neighbours (first and last hex)
    let mut v = bound.as_bytes().to_vec();
    v.swap(5, 36);
    labels.push(("farsawp".to_string(), String::from_utf8(v).unwrap()));
    for (name, label) in &labels {
        for (kind, reply) in [
            (
                "COMPLETE",
                format!("work\nTASK_REPORT {label}: COMPLETE done tip={TIP}\n"),
            ),
            (
                "PARTIAL",
                format!("half\nTASK_REPORT {label}: PARTIAL halfway\n"),
            ),
            (
                "BLOCKED",
                format!("half\nTASK_REPORT {label}: PARTIAL BLOCKED waiting\n"),
            ),
        ] {
            let got = classify_worker_reply(&reply, bound, None, breakp1_scope());
            assert_eq!(
                got,
                WorkerReply::Refused("worker_report_task_mismatch"),
                "{kind} {name} {label:?} must be refused"
            );
        }
    }
}

fn breakp1_report_once(label: &str, status: &str, open: usize) -> (String, Vec<JsonValue>, String) {
    let f = fx();
    seed_project(&f, PROJECT);
    let bound = must_create_in(&f, PROJECT, LEAD, Some(WORKER_ID)).id;
    if open == 2 {
        must_create_in(&f, PROJECT, LEAD, Some(WORKER_ID));
    }
    let summary = match status {
        "COMPLETE" => format!("work\nTASK_REPORT {label}: COMPLETE done tip={TIP}\n"),
        "PARTIAL" => format!("half\nTASK_REPORT {label}: PARTIAL halfway\n"),
        _ => format!("half\nTASK_REPORT {label}: PARTIAL BLOCKED waiting\n"),
    };
    let got = report_task(&f.tasks, &bound, &report_req(WORKER, &summary));
    let norm = |s: String| s.replace(&bound, "<bound>").replace(label, "<label>");
    let outcome = match &got {
        Ok(record) => format!(
            "ok state={:?} summary={:?} partial={:?}",
            record.state,
            record.summary.clone().map(norm),
            format!("{:?}", stored_field(&f, &bound, "partialReport"))
                .replace(&bound, "<bound>")
                .replace(label, "<label>")
        ),
        Err(err) => format!("err {err:?}")
            .replace(&bound, "<bound>")
            .replace(label, "<label>"),
    };
    let stored_summary = format!("{:?}", stored_field(&f, &bound, "summary"));
    (outcome, audit_events(&f), stored_summary)
}

#[test]
fn breakp1_task_report_matches_main_control() {
    // `task report` without a worktree is lenient on main (it books by the
    // bound id); the change must treat every non-typo label EXACTLY like a
    // far-away control label: same outcome, original label kept, no
    // writtenLabel audit key.
    let control_label = "task_ffffffffffffffffffffffffffffffff";
    for open in [1usize, 2usize] {
        for status in ["COMPLETE", "PARTIAL", "BLOCKED"] {
            let (control_outcome, _, _) = breakp1_report_once(control_label, status, open);
            let f = fx();
            seed_project(&f, PROJECT);
            let bound = must_create_in(&f, PROJECT, LEAD, Some(WORKER_ID)).id;
            for (name, label) in [
                ("two", two_flips(&bound)),
                ("otherform", "other-row".to_string()),
                ("short", "task_short".to_string()),
                ("trailspace", format!("{bound} ")),
                ("trailtab", format!("{bound}\t")),
                ("trailspace-typo", format!("{} ", flip_last(&bound))),
                ("changed", flip_last(&bound)),
                ("missing", missing_last(&bound)),
                ("doubled", doubled_last(&bound)),
                ("swapped", swapped_hex(&bound)),
            ] {
                let is_single = matches!(name, "changed" | "missing" | "doubled" | "swapped");
                if open == 1 && is_single {
                    continue; // accepted typos: covered by the change's own table
                }
                let (outcome, audits, stored) = breakp1_report_once(&label, status, open);
                assert_eq!(
                    outcome, control_outcome,
                    "{status} {name} {label:?} open={open} must behave as main's control:\n got {outcome}\n ctl {control_outcome}"
                );
                let leaked = audits
                    .iter()
                    .any(|event| format!("{event:?}").contains("writtenLabel"));
                assert!(
                    !leaked,
                    "{status} {name} {label:?} open={open} must leave no writtenLabel: {audits:?}"
                );
                let _ = stored;
            }
        }
    }
}

#[test]
fn breakp1_collisions_match_main_control_through_task_report() {
    // A typo label that IS another task's id must not be normalized: through
    // `task report` the outcome must equal the far-away control label's
    // outcome (main's leniency), with the stored summary keeping the label as
    // written and no writtenLabel audit key.
    let control_label = "task_ffffffffffffffffffffffffffffffff";
    for (name, state, assignee) in [
        ("closed", "DONE", Some("worker-2")),
        ("open-elsewhere", "ASSIGNED", Some("worker-2")),
        ("open-unassigned", "ASSIGNED", None),
    ] {
        for status in ["COMPLETE", "PARTIAL", "BLOCKED"] {
            let (control_outcome, _, _) = breakp1_report_once(control_label, status, 1);
            let f = fx();
            seed_project(&f, PROJECT);
            let bound = must_create_in(&f, PROJECT, LEAD, Some(WORKER_ID)).id;
            let typo = flip_last(&bound);
            raw_task(&f, &typo, state, assignee, &[]);
            let summary = match status {
                "COMPLETE" => format!("work\nTASK_REPORT {typo}: COMPLETE done tip={TIP}\n"),
                "PARTIAL" => format!("half\nTASK_REPORT {typo}: PARTIAL halfway\n"),
                _ => format!("half\nTASK_REPORT {typo}: PARTIAL BLOCKED waiting\n"),
            };
            let got = report_task(&f.tasks, &bound, &report_req(WORKER, &summary));
            let norm = |s: String| s.replace(&bound, "<bound>").replace(&typo, "<label>");
            let outcome = match &got {
                Ok(record) => format!(
                    "ok state={:?} summary={:?} partial={:?}",
                    record.state,
                    record.summary.clone().map(norm),
                    format!("{:?}", stored_field(&f, &bound, "partialReport"))
                        .replace(&bound, "<bound>")
                        .replace(&typo, "<label>")
                ),
                Err(err) => format!("err {err:?}")
                    .replace(&bound, "<bound>")
                    .replace(&typo, "<label>"),
            };
            assert_eq!(
                outcome, control_outcome,
                "{status} {name} collision must behave as main's control:\n got {outcome}\n ctl {control_outcome}"
            );
            let audits = audit_events(&f);
            let leaked = audits
                .iter()
                .any(|event| format!("{event:?}").contains("writtenLabel"));
            assert!(
                !leaked,
                "{status} {name} collision must leave no writtenLabel: {audits:?}"
            );
            if got.is_ok() {
                let stored = format!("{:?}", stored_field(&f, &bound, "summary"));
                assert!(
                    stored.contains(&typo),
                    "{status} {name} stored summary must keep the label as written: {stored}"
                );
            }
        }
    }
}

#[test]
fn breakp1_huge_inputs_stay_linear_and_correct() {
    // 5 MB reply/summary: the classifier and the report path stay correct
    // (no hang, no truncation of the verdict).
    let bound = "task_0123456789abcdef0123456789abcdef";
    let typo = flip_last(bound);
    let scope = ReportScope {
        label_is_other_task: false,
        seat_open_tasks: 1,
    };
    let pad = "x".repeat(5 * 1024 * 1024);
    let reply = format!("{pad}\nwork\nTASK_REPORT {typo}: COMPLETE done tip={TIP}\n");
    match classify_worker_reply(&reply, bound, None, scope) {
        WorkerReply::Complete {
            reply: kept,
            written_label,
            ..
        } => {
            assert_eq!(written_label.as_deref(), Some(typo.as_str()));
            assert!(kept.contains(&format!("TASK_REPORT {bound}:")));
        }
        other => panic!(
            "huge typo reply must classify complete, got {:?}",
            std::mem::discriminant(&other)
        ),
    }
    let f = fx();
    seed_project(&f, PROJECT);
    let bound = must_create_in(&f, PROJECT, LEAD, Some(WORKER_ID)).id;
    let typo = flip_last(&bound);
    let summary = format!("{pad}\nwork\nTASK_REPORT {typo}: COMPLETE done tip={TIP}\n");
    let got = report_task(&f.tasks, &bound, &report_req(WORKER, &summary));
    assert!(got.is_ok(), "huge typo summary must book: {got:?}");
    let stored = format!("{:?}", stored_field(&f, &bound, "summary"));
    assert!(stored.contains(&format!("TASK_REPORT {bound}:")));
}

#[test]
fn breakp1_repeated_char_bounds_classify_correctly() {
    // Bounds with runs of equal chars stress del/dup/swap alignment.
    for bound in [
        format!("task_{}", "a".repeat(32)),
        format!("task_{}", "0".repeat(32)),
        "task_abababababababababababababababab".to_string(),
        "task_00000000000000000000000000000001".to_string(),
    ] {
        assert_eq!(bound.len(), 37);
        let scope = ReportScope {
            label_is_other_task: false,
            seat_open_tasks: 1,
        };
        // Every single edit with intact prefix must be accepted.
        for at in 5..bound.len() {
            // substitution
            let mut b = bound.as_bytes().to_vec();
            b[at] = if b[at] == b'0' { b'1' } else { b'0' };
            let label = String::from_utf8(b).unwrap();
            let reply = format!("work\nTASK_REPORT {label}: COMPLETE done tip={TIP}\n");
            assert!(
                matches!(
                    classify_worker_reply(&reply, &bound, None, scope),
                    WorkerReply::Complete { .. }
                ),
                "sub@{at} of {bound} must be accepted: {label:?}"
            );
            // deletion
            let mut s = bound.clone();
            s.remove(at);
            let reply = format!("work\nTASK_REPORT {s}: COMPLETE done tip={TIP}\n");
            assert!(
                matches!(
                    classify_worker_reply(&reply, &bound, None, scope),
                    WorkerReply::Complete { .. }
                ),
                "del@{at} of {bound} must be accepted: {s:?}"
            );
            // doubling
            let mut s = bound.clone();
            let c = s.as_bytes()[at] as char;
            s.insert(at, c);
            let reply = format!("work\nTASK_REPORT {s}: COMPLETE done tip={TIP}\n");
            assert!(
                matches!(
                    classify_worker_reply(&reply, &bound, None, scope),
                    WorkerReply::Complete { .. }
                ),
                "dup@{at} of {bound} must be accepted: {s:?}"
            );
        }
        for at in 5..bound.len() - 1 {
            let mut b = bound.as_bytes().to_vec();
            b.swap(at, at + 1);
            let label = String::from_utf8(b).unwrap();
            let reply = format!("work\nTASK_REPORT {label}: COMPLETE done tip={TIP}\n");
            let got = classify_worker_reply(&reply, &bound, None, scope);
            if label == bound {
                assert!(
                    matches!(got, WorkerReply::Complete { .. }),
                    "swap@{at} of {bound} is the id itself and must book"
                );
            } else {
                assert!(
                    matches!(got, WorkerReply::Complete { .. }),
                    "swap@{at} of {bound} must be accepted: {label:?} got {got:?}"
                );
            }
        }
        // Structured doubles must be refused.
        for (a, b) in [(5usize, 7usize), (10, 20), (30, 36)] {
            let mut v = bound.as_bytes().to_vec();
            for at in [a, b] {
                v[at] = if v[at] == b'0' { b'1' } else { b'0' };
            }
            let label = String::from_utf8(v).unwrap();
            if label == bound {
                continue;
            }
            let reply = format!("work\nTASK_REPORT {label}: COMPLETE done tip={TIP}\n");
            assert_eq!(
                classify_worker_reply(&reply, &bound, None, scope),
                WorkerReply::Refused("worker_report_task_mismatch"),
                "sub2@{a},{b} of {bound} must be refused: {label:?}"
            );
        }
    }
}

#[test]
fn breakp1_seat_count_states_through_task_report() {
    // Only ASSIGNED/IN_PROGRESS count as open. A second task in any other
    // state must not block the typo; a second ASSIGNED/IN_PROGRESS must.
    for second_state in [
        "PENDING",
        "READY",
        "ASSIGNED",
        "IN_PROGRESS",
        "REPORTED",
        "VERIFIED",
        "DONE",
        "FAILED",
        "CANCELLED",
    ] {
        let f = fx();
        seed_project(&f, PROJECT);
        let bound = must_create_in(&f, PROJECT, LEAD, Some(WORKER_ID)).id;
        let second = must_create_in(&f, PROJECT, LEAD, Some(WORKER_ID));
        set_state(&f, &second.id, second_state);
        // Bound itself IN_PROGRESS must still count as the one open task.
        set_state(&f, &bound, "IN_PROGRESS");
        let typo = flip_last(&bound);
        let summary = format!("half\nTASK_REPORT {typo}: PARTIAL halfway\n");
        let got = report_task(&f.tasks, &bound, &report_req(WORKER, &summary));
        let stored = format!("{:?}", stored_field(&f, &bound, "partialReport"));
        let normalized = stored.contains(&format!("TASK_REPORT {bound}:"));
        let counts = matches!(second_state, "ASSIGNED" | "IN_PROGRESS");
        assert_eq!(
            (got.is_ok(), normalized),
            (true, !counts),
            "second={second_state}: booking must normalize iff the second task is not open"
        );
    }
}

#[test]
fn breakp1_one_away_label_of_another_task_is_refused() {
    // The other-task gate specifically: a label one typo away from the
    // bound id that IS another task's id must be refused because it names
    // another task, not because of its distance.
    let bound = "task_0123456789abcdef0123456789abcdef";
    let typo = flip_last(bound);
    let scope = ReportScope {
        label_is_other_task: true,
        seat_open_tasks: 1,
    };
    for (kind, reply) in [
        (
            "COMPLETE",
            format!("work\nTASK_REPORT {typo}: COMPLETE done tip={TIP}\n"),
        ),
        (
            "PARTIAL",
            format!("half\nTASK_REPORT {typo}: PARTIAL halfway\n"),
        ),
        (
            "BLOCKED",
            format!("half\nTASK_REPORT {typo}: PARTIAL BLOCKED waiting\n"),
        ),
    ] {
        assert_eq!(
            classify_worker_reply(&reply, bound, None, scope),
            WorkerReply::Refused("worker_report_task_mismatch"),
            "{kind} one-away label of another task must be refused"
        );
    }
    assert_eq!(
        complete_report_tip(
            &format!("work\nTASK_REPORT {typo}: COMPLETE done tip={TIP}\n"),
            bound,
            scope
        ),
        None
    );
    assert_eq!(
        partial_report_reply_status(
            &format!("half\nTASK_REPORT {typo}: PARTIAL halfway\n"),
            bound,
            scope
        ),
        None
    );
}

#[test]
fn breakp1_secret_shaped_label_is_redacted_in_audit() {
    // End-to-end redaction: a secret-shaped written label must not reach
    // the audit in clear.
    let f = fx();
    seed_project(&f, PROJECT);
    let bound = must_create_in(&f, PROJECT, LEAD, Some(WORKER_ID)).id;
    let summary = format!("half\nTASK_REPORT {bound}: PARTIAL halfway\n");
    let mut request = report_req(WORKER, &summary);
    request.written_label = Some("AKIAIOSFODNN7EXAMPLE".to_string());
    let got = report_task(&f.tasks, &bound, &request);
    assert!(got.is_ok(), "books: {got:?}");
    let blob = format!("{:?}", audit_events(&f));
    assert!(
        !blob.contains("AKIAIOSFODNN7EXAMPLE"),
        "secret-shaped label must be redacted: {blob}"
    );
}

#[test]
fn report_after_many_settled_requests_checks_only_waiting_words() {
    use wefton_state_ports::store::{InsertRecord, StatePorts};
    let f = fx();
    let id = must_create_in(&f, PROJECT, LEAD, Some(WORKER_ID)).id;
    let store = f.state.store();
    let text = |value: &str| JsonValue::String(value.into());
    let insert = |key: &str, fields| {
        store
            .insert(
                "messages",
                &InsertRecord {
                    id: key.into(),
                    fields,
                },
            )
            .unwrap();
    };
    let settled = |key: &str, word: &str| {
        insert(
            key,
            [
                ("project_id".into(), text(PROJECT)),
                ("task_id".into(), text(&id)),
                ("delivery_state".into(), text("ACKNOWLEDGED")),
                ("type".into(), text("TASK_ASSIGN")),
                ("carriedWordIds".into(), JsonValue::Array(vec![text(word)])),
            ]
            .into(),
        );
    };
    for n in 0..513 {
        settled(&format!("old-{n}"), &format!("heard-{n}"));
    }
    assert!(
        wefton_messages::task_message::leader_words_waiting(store, PROJECT, &id)
            .unwrap()
            .is_empty()
    );
    insert(
        "late",
        [
            ("project_id".into(), text(PROJECT)),
            ("forWorkOf".into(), text(&id)),
            ("delivery_state".into(), text("QUEUED")),
        ]
        .into(),
    );
    let report = || report_task(&f.tasks, &id, &report_req(WORKER, "done"));
    assert_eq!(
        report().unwrap_err().details.get("reason"),
        Some(&text("leader_words_waiting"))
    );
    settled("takeover", "late");
    assert_eq!(report().unwrap().report_revision, 1);
}

#[test]
fn task_report_checks_foreign_ids_and_an_incomplete_project_index() {
    use std::sync::Arc;
    use wefton_state_ports::store::{InsertRecord, StatePorts};
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};

    const FOREIGN: &str = "proj_00000000000000000000000000000bb2";
    let dir = tempfile::tempdir().unwrap();
    let lock_timeout = std::time::Duration::from_secs(5);
    let root = Arc::new(storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: dir.path().into(),
            lock_timeout,
            max_cache_bytes: 0,
        }),
        open_audit_log(AuditLogOptions {
            file: dir.path().join("audit.log"),
            lock_timeout,
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        }),
        Box::new(FakeFs),
        Box::new(FakeCreds),
    ));
    root.store()
        .insert(
            "projects",
            &InsertRecord {
                id: FOREIGN.into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    let foreign = root.project_store(FOREIGN).unwrap();
    let crowded = Arc::new(wefton_testkit::state::FakeStatePorts::new());
    for index in 0..513 {
        crowded
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: format!("proj_{index:032x}"),
                    fields: Default::default(),
                },
            )
            .unwrap();
    }
    for status in ["COMPLETE", "PARTIAL", "PARTIAL BLOCKED"] {
        for case in ["unclaimed", "ASSIGNED", "DONE", "over-limit"] {
            let f = fx();
            let bound = must_create_in(&f, PROJECT, LEAD, Some(WORKER_ID)).id;
            let label = flip_last(&bound);
            if matches!(case, "ASSIGNED" | "DONE") {
                foreign
                    .insert(
                        "tasks",
                        &InsertRecord {
                            id: label.clone(),
                            fields: [
                                ("projectId".into(), JsonValue::String(FOREIGN.into())),
                                ("state".into(), JsonValue::String(case.into())),
                            ]
                            .into(),
                        },
                    )
                    .unwrap();
            }
            let machine: Arc<dyn StatePorts> = if case == "over-limit" {
                crowded.clone()
            } else {
                root.clone()
            };
            let tasks = f.tasks.clone().with_report_root(machine);
            let summary = format!("work\nTASK_REPORT {label}: {status} result tip={TIP}");
            if matches!(case, "ASSIGNED" | "DONE") {
                let scope = ReportScope {
                    label_is_other_task: foreign.get("tasks", &label).unwrap().is_some(),
                    seat_open_tasks: 1,
                };
                assert_eq!(
                    classify_worker_reply(&summary, &bound, None, scope),
                    WorkerReply::Refused("worker_report_task_mismatch")
                );
                // A row explicitly named by the brief is a separate admission rule.
                let row = classify_worker_reply(&summary, &bound, Some(&label), scope);
                assert!(
                    matches!(
                        row,
                        WorkerReply::Complete { written_label: Some(ref written), .. }
                        | WorkerReply::Partial { written_label: Some(ref written), .. }
                        if written == &label
                    ),
                    "{row:?}"
                );
            }
            let got = report_task(&tasks, &bound, &report_req(WORKER, &summary));
            let normalized = audit_events(&f)
                .iter()
                .any(|event| format!("{event:?}").contains("writtenLabel"));
            assert_eq!(normalized, case == "unclaimed", "{status} {case}: {got:?}");
            let record = got.unwrap();
            if case != "unclaimed" {
                assert_eq!(
                    record.summary.as_deref(),
                    Some(summary.as_str()),
                    "{status} {case}"
                );
            }
        }
    }
}
