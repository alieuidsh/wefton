//! Measures rendered role-pack size (bytes, chars, estimated tokens) across
//! all five roles and the real prompt/diff/spec shapes.
use super::*;

fn est_tokens(s: &str) -> usize {
    let mut ascii = 0usize;
    let mut non_ascii = 0usize;
    for ch in s.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            non_ascii += 1;
        }
    }
    ascii.div_ceil(4) + non_ascii
}

fn extract_pack_section(sent: &str) -> &str {
    let start = sent.find("Context pack (role: ").unwrap_or(0);
    let rest = &sent[start..];
    match rest.find("\n\n---\n\n") {
        Some(end) => &rest[..end],
        None => rest,
    }
}

fn seed_brief(rig: &Rig, brief: &str) {
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            if let Some(JsonValue::Object(body)) = row.fields.get_mut("body") {
                body.insert("text".into(), JsonValue::String(brief.into()));
            }
            Ok(None)
        })
        .unwrap();
}

fn seed_specs(rig: &Rig, root: &str) -> String {
    let mut names = Vec::new();
    for i in 1..=5 {
        let rel = format!("specs/spec-{i}.md");
        let full = format!("{root}/{rel}");
        rig.fs
            .probe_paths
            .lock()
            .unwrap()
            .insert(full.clone().into(), false);
        let body = format!(
            "# Spec {i}\n{}\nEND-SPEC-{i}\n",
            "specification detail line.\n".repeat(380)
        );
        rig.fs
            .files
            .lock()
            .unwrap()
            .insert(full.into(), body.into_bytes());
        names.push(rel);
    }
    format!("Implement according to {}", names.join(" "))
}

fn seed_diff(rig: &Rig, bytes: usize, with_verdict: bool) {
    let line = "+pub fn line_content() -> usize { 42 }\n";
    let mut diff = String::with_capacity(bytes);
    while diff.len() < bytes {
        diff.push_str(line);
    }
    diff.truncate(diff.floor_char_boundary(bytes));
    seed_worker_diff_file(rig, diff.as_bytes().to_vec());
    // Stored diffText is capped at 262,144 bytes by review_assign::changed_files.
    let stored = if diff.len() > 262_144 {
        let marker = "... stored diff truncated at 262144 bytes";
        let end = diff.floor_char_boundary(262_144 - marker.len() - 1);
        format!("{}\n{marker}", &diff[..end])
    } else {
        diff
    };
    rig.state
        .project
        .update("tasks", "t1", None, &mut |row| {
            row.fields
                .insert("diffText".into(), JsonValue::String(stored.clone()));
            if with_verdict {
                row.fields.insert(
                    "lastReworkFindings".into(),
                    JsonValue::String(
                        "Finding: src/lib.rs:10 | must | what: prior finding text".into(),
                    ),
                );
            }
            Ok(None)
        })
        .unwrap();
}

fn row_for(role: &str, shape: &str) -> (usize, usize, usize, usize, bool, bool, bool, bool, bool) {
    let rig = if role == "reviewer" {
        review_rig()
    } else {
        rig()
    };
    *rig.agents.role.lock().unwrap() = role.into();
    let short = "Fix the task queue ordering so completed jobs stay in chronological order when two workers report within the same second. Update the unit test accordingly.";
    let zh6000: String = "中文任務說明段落測試內容包含檔案與驗收條件"
        .chars()
        .cycle()
        .take(6000)
        .collect();
    match shape {
        "short" => seed_brief(&rig, short),
        "zh6000" => seed_brief(&rig, &zh6000),
        "diff9k" => {
            seed_brief(&rig, short);
            if role == "reviewer" {
                seed_diff(&rig, 9 * 1024, true);
            }
        }
        "diff60k" => {
            seed_brief(&rig, short);
            if role == "reviewer" {
                seed_diff(&rig, 60 * 1024, true);
            }
        }
        "diff2m" => {
            seed_brief(&rig, short);
            if role == "reviewer" {
                seed_diff(&rig, 2 * 1024 * 1024, true);
            }
        }
        "5specs" => {
            let root = if role == "reviewer" {
                review_copy_dir()
            } else {
                "/fixture/work".to_string()
            };
            let brief = seed_specs(&rig, &root);
            seed_brief(&rig, &brief);
        }
        _ => panic!("unknown shape {shape}"),
    }
    let sent = run(&rig, "run1", role == "worker");
    let pack = extract_pack_section(&sent);
    let has_page_marker = pack.contains("PACK_PAGE_TRUNCATED");
    let has_sources = pack.contains("sources:");
    let has_report = pack.contains("report:");
    let has_verdict = pack.contains("previous_verdict");
    let has_copy = pack.contains("copy:");
    (
        pack.len(),
        est_tokens(pack),
        sent.len(),
        est_tokens(&sent),
        has_page_marker,
        has_sources,
        has_report,
        has_verdict,
        has_copy,
    )
}

#[test]
fn measure_rootpack_shapes() {
    let roles = [
        "worker",
        "reviewer",
        "researcher",
        "dispatcher",
        "integrator",
    ];
    let shapes = ["short", "zh6000", "diff9k", "diff60k", "diff2m", "5specs"];
    println!(
        "ROLE | SHAPE | PACK_B | PACK_TOK | TURN_B | TURN_TOK | PAGED | SOURCES | REPORT | VERDICT | COPY"
    );
    for role in roles {
        for shape in shapes {
            if shape.starts_with("diff") && role != "reviewer" {
                continue;
            }
            let (pb, pt, tb, tt, paged, src, rep, ver, copy) = row_for(role, shape);
            assert!(!paged, "{role}/{shape} must never emit PACK_PAGE_TRUNCATED");
            assert!(src, "{role}/{shape} lost sources:");
            if role == "reviewer" {
                assert!(rep, "{role}/{shape} lost report:");
                assert!(copy, "{role}/{shape} lost copy:");
                if shape.starts_with("diff") {
                    assert!(ver, "{role}/{shape} lost previous_verdict");
                }
            }
            println!(
                "{role} | {shape} | {pb} | {pt} | {tb} | {tt} | {paged} | {src} | {rep} | {ver} | {copy}"
            );
        }
    }
}

#[test]
fn reviewer_with_worker_diff_file_and_acceptance_keeps_all_metadata() {
    let rig = review_rig();
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            if let Some(JsonValue::Object(body)) = row.fields.get_mut("body") {
                body.insert(
                    "workerDiffFile".into(),
                    JsonValue::String("/tmp/worker-review.diff".into()),
                );
            }
            Ok(None)
        })
        .unwrap();
    rig.state
        .project
        .update("tasks", "t1", None, &mut |row| {
            row.fields.insert(
                "acceptanceCriteria".into(),
                JsonValue::Array(vec![JsonValue::String("all unit tests pass".into())]),
            );
            row.fields.insert(
                "lastReworkFindings".into(),
                JsonValue::String("Finding: a.rs:1 | must | fix nil".into()),
            );
            row.fields
                .insert("diffText".into(), JsonValue::String("d".repeat(120_000)));
            Ok(None)
        })
        .unwrap();
    let sent = run(&rig, "run1", false);
    assert!(sent.contains("acceptance: all unit tests pass"), "{sent}");
    assert!(
        sent.contains("previous_verdict: Finding: a.rs:1 | must | fix nil"),
        "{sent}"
    );
    assert!(sent.contains("/tmp/worker-review.diff"), "{sent}");
    assert!(!sent.contains("git diff HEAD"), "{sent}");
    assert!(!sent.contains("PACK_PAGE_TRUNCATED"), "{sent}");
    assert!(
        sent.find("report: TASK_REPORT t1: complete").unwrap() < sent.find("diff: ").unwrap(),
        "report must precede diff body"
    );
}

#[test]
fn worker_chinese_6000_chars_brief_and_rework_preserved_without_cut() {
    let rig = rig();
    let zh6000: String = "中文任務說明".chars().cycle().take(6000).collect();
    assert_eq!(zh6000.len(), 18000);
    seed_brief(&rig, &zh6000);
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".into(),
                fields: [(
                    "lastReworkFindings".into(),
                    JsonValue::String("請修正邊界條件".repeat(500)),
                )]
                .into(),
            },
        )
        .unwrap();
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields
                .insert("task_id".into(), JsonValue::String("t1".into()));
            Ok(None)
        })
        .unwrap();
    let sent = run(&rig, "run1", true);
    assert!(
        sent.contains(&zh6000),
        "6000-char Chinese brief must be delivered whole"
    );
    assert!(
        sent.contains(&"請修正邊界條件".repeat(500)),
        "Chinese rework must stay whole"
    );
    assert!(!sent.contains(" [cut]"), "no silent 4096-byte [cut]");
    assert!(!sent.contains("PACK_PAGE_TRUNCATED"));
}

fn measure_tokensave_prefix(role: &str, enabled: bool) {
    let rig = if role == "reviewer" {
        review_rig()
    } else {
        rig()
    };
    *rig.agents.role.lock().unwrap() = role.into();
    if !enabled {
        rig.legacy_prompt_prefix();
    }
    let first = run(&rig, "run1", role == "worker");
    rig.routed.store(false, std::sync::atomic::Ordering::SeqCst);
    seed_brief(&rig, "Follow-up with fresh message text.");
    if role == "reviewer" {
        rig.state
            .project
            .update("tasks", "t1", None, &mut |task| {
                task.fields.insert(
                    "reworkRound".into(),
                    JsonValue::Number(JsonNumber::Unsigned(2)),
                );
                Ok(None)
            })
            .unwrap();
        let text = |value: &str| JsonValue::String(value.into());
        rig.state
            .project
            .insert(
                "runs",
                &InsertRecord {
                    id: "run2".into(),
                    fields: [
                        ("runId".into(), text("run2")),
                        ("projectId".into(), text("p1")),
                        ("agentId".into(), text("a1")),
                        ("status".into(), text("queued")),
                        ("requestMessageId".into(), text("m1")),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    let second = run(&rig, "run2", role == "worker");
    let bytes = first
        .bytes()
        .zip(second.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    println!(
        "TOKENSAVE-PREFIX {role} enabled={enabled}: {bytes} shared bytes (first differing byte, zero-based); turns {} and {} bytes",
        first.len(),
        second.len()
    );
    println!("FIRST\n{first}\nSECOND\n{second}");
    assert!(second.contains("Follow-up with fresh message text."));
    if !enabled {
        return;
    }
    let start = first.find("Context pack (role: ").unwrap();
    assert!(bytes >= start, "{role} lost the role prefix");
    let stable_pack = &first[start..first.floor_char_boundary(bytes)];
    assert!(
        stable_pack
            .lines()
            .any(|line| line.starts_with("sources: ")),
        "{role} put turn-specific fields before seat rules"
    );
}

#[test]
fn tokensave_prefix_worker() {
    measure_tokensave_prefix("worker", false);
    measure_tokensave_prefix("worker", true);
}

#[test]
fn tokensave_prefix_reviewer() {
    measure_tokensave_prefix("reviewer", false);
    measure_tokensave_prefix("reviewer", true);
}

#[test]
fn tokensave_prefix_dispatcher() {
    measure_tokensave_prefix("dispatcher", false);
    measure_tokensave_prefix("dispatcher", true);
}

fn seed_index_pointer(rig: &Rig) {
    let dir = rig.state.data_dir.path().join("index/p1");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("CURRENT"), br#"{"commit":"abc123"}"#).unwrap();
}

#[test]
fn host_keeps_index_guidance_after_a_failed_rebuild() {
    let rig = rig();
    seed_index_pointer(&rig);
    std::fs::write(
        rig.state
            .data_dir
            .path()
            .join("index/p1/LAST_BUILD_STATUS.json"),
        br#"{"ok":false,"reason":"parser_missing"}"#,
    )
    .unwrap();

    let sent = run(&rig, "run1", true);
    assert!(sent.contains("wefton outline <file>"), "{sent}");
    assert!(sent.contains("parser_missing"), "{sent}");
    assert!(sent.contains("abc123"), "{sent}");
}

#[test]
fn host_keeps_the_index_notice_on_the_first_page_of_a_full_pack() {
    let rig = build_rig_with_resource_provider(false, false, Arc::new(|| "資".repeat(8_000)));
    rig.fs.real_prompt_dirs.store(true, Ordering::Relaxed);
    *rig.agents.role.lock().unwrap() = "dispatcher".into();
    *rig.limits.lock().unwrap() = JsonValue::Object(
        [(
            "packs".into(),
            JsonValue::Object(
                [
                    (
                        "inline_cap_chars".into(),
                        JsonValue::Number(JsonNumber::Unsigned(32_000)),
                    ),
                    (
                        "pack_ceiling_bytes".into(),
                        JsonValue::Number(JsonNumber::Unsigned(16_384)),
                    ),
                ]
                .into(),
            ),
        )]
        .into(),
    );
    seed_index_pointer(&rig);
    std::fs::write(
        rig.state
            .data_dir
            .path()
            .join("index/p1/LAST_BUILD_STATUS.json"),
        br#"{"ok":false,"reason":"parser_missing"}"#,
    )
    .unwrap();

    let sent = run(&rig, "run1", false);
    let pack = extract_pack_section(&sent);
    assert!(pack.contains("full-pack"), "the first page must overflow");
    assert!(
        pack.contains("Read the full pack before you act")
            && pack.contains("在採取行動前請閱讀完整內容"),
        "{pack}"
    );
    // The notice stands after the shared fields, so on overflow it rides in
    // the staged full pack the first page points at, not on the first page.
    assert!(
        !pack.lines().any(|line| line.starts_with("code_index:")),
        "the first page must keep the shared prefix stable: {pack}"
    );
    let full = read_staged_full_pack(rig.state.data_dir.path());
    assert!(
        full.lines()
            .any(|line| line.starts_with("code_index:") && line.contains("parser_missing")),
        "the staged full pack lost the code index notice"
    );
    assert!(full.contains(&"資".repeat(8_000)));
    assert!(
        pack.len() <= 16_384,
        "including the full-pack pointer, sent {} bytes",
        pack.len()
    );
}

fn read_staged_full_pack(root: &std::path::Path) -> String {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().contains("full-pack"))
            {
                return std::fs::read_to_string(&path).unwrap();
            }
        }
    }
    panic!("no staged full-pack file under {}", root.display());
}

#[test]
fn tokensave_outline_guidance_only_with_an_index() {
    const GUIDANCE: &str = "For a file over 1,000 lines, run `wefton outline <file>` first, then read only the line ranges you need.";
    for role in ["worker", "reviewer"] {
        for indexed in [false, true] {
            let rig = if role == "reviewer" {
                review_rig()
            } else {
                rig()
            };
            *rig.agents.role.lock().unwrap() = role.into();
            if indexed {
                seed_index_pointer(&rig);
            }
            let sent = run(&rig, "run1", role == "worker");
            assert_eq!(sent.contains(GUIDANCE), indexed, "{role}: {sent}");
        }
    }
}

#[test]
fn tokensave_prefix_records_drift_from_the_host_turn() {
    let rig = rig();
    run(&rig, "run1", true);
    // Plant an old rendered prefix while leaving the stored source
    // fingerprint alone. Only what the seat actually sees has drifted.
    rig.state
        .project
        .update("prompt-prefixes", "a1", None, &mut |row| {
            row.fields.insert(
                "prefix".into(),
                JsonValue::String("planted-old-rendering".into()),
            );
            Ok(None)
        })
        .expect("the first turn saved its prefix");
    rig.requeue_fixture_message();
    run(&rig, "run2", true);
    let notices = || {
        rig.state
            .project
            .list("prompt-prefix-notices", &|_| true)
            .unwrap()
    };
    assert_eq!(notices().len(), 1, "one drift notice for the second turn");

    rig.requeue_fixture_message();
    seed_index_pointer(&rig);
    assert!(run(&rig, "run3", true).contains("wefton outline <file>"));
    assert_eq!(
        notices().len(),
        1,
        "a real source change creates no drift notice"
    );
}

#[test]
fn dispatcher_pack_does_not_treat_documentation_and_unused_imports_as_security_changes() {
    for (description, expect_security) in [
        ("delete the unused import", false),
        ("edit permissions.md", false),
        ("delete stored customer records", true),
        ("delete the unused import table", true),
        ("delete the unused import and unlink customer records", true),
        ("delete the unused import and delete customer records", true),
        ("edit permissions.md and change file permissions", true),
    ] {
        let rig = rig();
        *rig.agents.role.lock().unwrap() = "dispatcher".into();
        seed_brief(&rig, description);
        let sent = run(&rig, "run1", false);
        let line = sent
            .lines()
            .find(|line| line.contains("signals:"))
            .expect("dispatcher signals");
        assert_eq!(
            line.contains("security:"),
            expect_security,
            "{description}: {line}"
        );
    }
}

#[test]
fn worker_turn_keeps_note_on_one_line_and_drops_it_after_removal() {
    let rig = rig();
    rig.state
        .project
        .insert(
            "project-memory",
            &InsertRecord {
                id: "mem_one".into(),
                fields: [
                    ("author".into(), JsonValue::String("agent:other".into())),
                    (
                        "text".into(),
                        JsonValue::String("packed-note\u{2028}next\u{0085}line\u{2029}last".into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    let first = run(&rig, "run1", true);
    assert_eq!(first.matches("packed-note").count(), 1);
    assert!(first.contains("[mem_one | agent:other] packed-note next line last"));
    rig.state
        .project
        .delete("project-memory", "mem_one", None)
        .unwrap();
    rig.routed.store(false, Ordering::SeqCst);
    let second = run(&rig, "run2", true);
    assert!(second.contains("Context pack (role: worker)"));
    assert!(!second.contains("packed-note") && !second.contains("project_memory:"));
}
