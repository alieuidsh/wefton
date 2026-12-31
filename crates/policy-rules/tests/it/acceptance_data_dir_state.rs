use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_policy_rules::core_data_dir_state::{
    DataDirEntryClass, DataDirEntryKind, DataDirStateTable, backup_name_allowed,
    classify_data_dir_entry, is_transient_name, load_data_dir_state, restore_entries,
    unclassified_names,
};

const ENTRIES: [(&str, &str, &str, &str); 47] = [
    (
        "accounting",
        "dir",
        "restore",
        "attempt receipts, retention boundaries and frozen accounting notice delivery state",
    ),
    (
        "api-route.json",
        "file",
        "restore",
        "configured API routing settings",
    ),
    (
        "audit.jsonl",
        "file",
        "restore",
        "active hash-chained audit log; the chain is checked again after restore (audit verify)",
    ),
    (
        "audit-segments.json",
        "file",
        "restore",
        "manifest for sealed audit segments",
    ),
    (
        "audit-archive",
        "dir",
        "restore",
        "archived sealed audit segments, still covered by audit verify",
    ),
    (
        "projects.json",
        "file",
        "restore",
        "project records (store collection)",
    ),
    (
        "agents.json",
        "file",
        "restore",
        "agent records (store collection)",
    ),
    (
        "messages.json",
        "file",
        "restore",
        "mailbox and delivery state (store collection)",
    ),
    (
        "message-summaries.json",
        "file",
        "restore",
        "retained message summaries for insights and retention (store collection)",
    ),
    (
        "tasks.json",
        "file",
        "restore",
        "task state (store collection)",
    ),
    (
        "gpu-jobs.json",
        "file",
        "restore",
        "managed GPU jobs with their state, checkpoints and resume count, so a job resumes after a restore (store collection)",
    ),
    (
        "gpu-grants.json",
        "file",
        "restore",
        "GPU grants given inside human-set windows (store collection)",
    ),
    (
        "task-summaries.json",
        "file",
        "restore",
        "archived task summaries retained for project insights (store collection)",
    ),
    (
        "leases.json",
        "file",
        "restore",
        "leadership lease and epoch (store collection); restored so the epoch, a fencing token, keeps increasing",
    ),
    (
        "approvals.json",
        "file",
        "restore",
        "approvals (store collection); a consumed single-use approval stays consumed",
    ),
    (
        "skills.json",
        "file",
        "restore",
        "skill proposals and decisions (store collection); approved skills stay approved after a restore",
    ),
    (
        "skill-summaries.json",
        "file",
        "restore",
        "archived compact summaries of decided skill proposals pruned by retention (store collection)",
    ),
    (
        "mcp-servers.json",
        "file",
        "restore",
        "MCP server proposals and decisions (store collection); environment values are never stored, only names",
    ),
    (
        "mcp-server-summaries.json",
        "file",
        "restore",
        "archived compact summaries of decided MCP servers pruned by retention (store collection)",
    ),
    (
        "agent-context.json",
        "file",
        "restore",
        "topic completion and turns since compaction, one per agent (store collection)",
    ),
    (
        "runtime-sessions.json",
        "file",
        "restore",
        "resume records, one per agent (store collection)",
    ),
    (
        "plugins.json",
        "file",
        "restore",
        "installed plugin records (store collection); the plugin folders outside the data directory are not in a backup",
    ),
    (
        "model-policy.json",
        "file",
        "restore",
        "model policy record (store collection)",
    ),
    (
        "model-policy-backups.json",
        "file",
        "restore",
        "previous model policies retained for undo (store collection)",
    ),
    (
        "images-state.json",
        "file",
        "restore",
        "image channel state: current tag, pending switch, notified versions",
    ),
    (
        "maintenance-versions.json",
        "file",
        "restore",
        "last observed versions by project, separate from capability reports",
    ),
    (
        "service-volume-owners.json",
        "file",
        "restore",
        "runtime assigned to an existing shared discovery home",
    ),
    (
        "usage-state.json",
        "file",
        "restore",
        "last usage state, so only new alerts are sent after a restore",
    ),
    (
        "models-missing.json",
        "file",
        "restore",
        "missing-model reminder state",
    ),
    (
        "model-price-checks.json",
        "file",
        "restore",
        "per-project price check schedule",
    ),
    (
        "budget",
        "dir",
        "restore",
        "append-only reservation ledger per project and runtime; restoring it keeps the turn budget used",
    ),
    (
        "message-failures",
        "dir",
        "restore",
        "failed-turn counter per message, so a failing message is not retried forever after a restore",
    ),
    (
        "secret.key",
        "file",
        "never",
        "HMAC secret for agent tokens; never copied. A restore takes it only from --secret-key-file",
    ),
    (
        "containers",
        "dir",
        "skip",
        "per-agent container state volumes and git config; container volumes are not in a backup",
    ),
    (
        "plugin-state",
        "dir",
        "skip",
        "per-plugin state folders mounted into containers (the CLI's own home); may hold CLI credentials",
    ),
    (
        "usage",
        "dir",
        "skip",
        "per-runtime state folders for usage queries (the CLI's own home); may hold CLI credentials",
    ),
    (
        "usage-pool-sources.json",
        "file",
        "skip",
        "human-configured source paths are specific to this machine and must be configured again after a restore",
    ),
    (
        "usage-pool-plans.json",
        "file",
        "restore",
        "human-selected subscription plan identifiers",
    ),
    (
        "models-sync",
        "dir",
        "skip",
        "per-plugin model discovery state (the CLI's own home); may hold CLI credentials",
    ),
    (
        "runner",
        "dir",
        "skip",
        "runner state of live processes: pid and stop files, child and health records, agent locks",
    ),
    (
        "runs",
        "dir",
        "skip",
        "agent run records and logs of child processes; the replies themselves are in messages.json",
    ),
    (
        "sandbox-hosts",
        "dir",
        "skip",
        "live host and container records; the next command reaps the containers of a dead owner",
    ),
    ("locks", "dir", "skip", "lock files of the wefton core"),
    (
        "images-build",
        "dir",
        "skip",
        "build scratch folders of image candidates",
    ),
    (
        "verify-logs",
        "dir",
        "skip",
        "verification logs (default location of verify --log-dir)",
    ),
    (
        "worktrees",
        "dir",
        "skip",
        "git worktrees of agents; a backup does not include repositories or worktrees",
    ),
    (
        "runner.pause",
        "file",
        "skip",
        "operator pause flag; a restore starts unpaused",
    ),
];

const PATTERNS: [&str; 4] = [
    "\\.lock$",
    "\\.tmp$",
    "\\.restore-aside$",
    "\\.stale\\.[0-9a-f]+$",
];

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn map(pairs: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn entry(kind: &str, class: &str, reason: &str) -> JsonValue {
    map(vec![
        ("kind", text(kind)),
        ("class", text(class)),
        ("reason", text(reason)),
    ])
}

fn patterns(list: Vec<JsonValue>) -> JsonValue {
    map(vec![("patterns", JsonValue::Array(list))])
}

fn shipped() -> JsonValue {
    let entries: BTreeMap<String, JsonValue> = ENTRIES
        .iter()
        .map(|(name, kind, class, reason)| (name.to_string(), entry(kind, class, reason)))
        .collect();
    let transient = patterns(PATTERNS.iter().map(|p| text(p)).collect());
    map(vec![
        ("entries", JsonValue::Object(entries)),
        ("transient", transient),
    ])
}

fn with_entry(mut config: JsonValue, name: &str, value: JsonValue) -> JsonValue {
    let entries = match &mut config {
        JsonValue::Object(root) => root.get_mut("entries"),
        _ => None,
    };
    if let Some(JsonValue::Object(entries)) = entries {
        entries.insert(name.to_string(), value);
    }
    config
}

fn with_patterns(mut config: JsonValue, list: Vec<JsonValue>) -> JsonValue {
    if let JsonValue::Object(root) = &mut config {
        root.insert("transient".to_string(), patterns(list));
    }
    config
}

fn table() -> DataDirStateTable {
    match load_data_dir_state(&shipped()) {
        Ok(table) => table,
        Err(e) => panic!("the shipped config was refused: {e:?}"),
    }
}

fn empty_table() -> DataDirStateTable {
    let config = map(vec![
        ("entries", JsonValue::Object(BTreeMap::new())),
        ("transient", patterns(vec![text("\\.lock$")])),
    ]);
    match load_data_dir_state(&config) {
        Ok(table) => table,
        Err(e) => panic!("the empty config was refused: {e:?}"),
    }
}

fn refusal(result: Result<DataDirStateTable, WeftonError>) -> WeftonError {
    match result {
        Ok(_) => panic!("the config was accepted but a refusal was expected"),
        Err(e) => e,
    }
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn f23_shipped_config_loads_every_entry_classified() {
    let table = table();
    assert!(table.entries.len() > 30);
    for entry in &table.entries {
        assert!(
            matches!(entry.kind, DataDirEntryKind::File | DataDirEntryKind::Dir),
            "{}",
            entry.name
        );
        assert!(
            matches!(
                entry.entry_class,
                DataDirEntryClass::Restore | DataDirEntryClass::Skip | DataDirEntryClass::Never
            ),
            "{}",
            entry.name
        );
        assert!(!entry.reason.trim().is_empty(), "{}", entry.name);
    }
}

#[test]
fn f23_restore_set_and_secret_key_never() {
    let table = table();
    let restore = restore_entries(&table);
    assert!(
        restore
            .iter()
            .any(|e| e.name == "audit.jsonl" && matches!(e.kind, DataDirEntryKind::File))
    );
    assert!(
        restore
            .iter()
            .any(|e| e.name == "budget" && matches!(e.kind, DataDirEntryKind::Dir))
    );
    for name in [
        "approvals.json",
        "maintenance-versions.json",
        "service-volume-owners.json",
    ] {
        assert!(restore.iter().any(|e| e.name == name), "{name}");
    }
    let secret = classify_data_dir_entry(&table, "secret.key");
    assert!(
        matches!(secret.entry, Some(ref e) if matches!(e.entry_class, DataDirEntryClass::Never))
    );
    assert!(!restore.iter().any(|e| e.name == "secret.key"));
}

#[test]
fn f23_load_refuses_blank_reason() {
    let config = with_entry(shipped(), "x.json", entry("file", "restore", " "));
    let e = refusal(load_data_dir_state(&config));
    assert_eq!(e.code, ErrorCode::InvalidInput);
    assert!(e.message.contains("x.json"), "{}", e.message);
}

#[test]
fn f23_load_refuses_unknown_class() {
    let config = with_entry(shipped(), "x.json", entry("file", "maybe", "r"));
    let e = refusal(load_data_dir_state(&config));
    assert_eq!(e.code, ErrorCode::InvalidInput);
    assert!(e.message.contains("x.json"), "{}", e.message);
}

#[test]
fn f23_load_refuses_unknown_kind() {
    let config = with_entry(shipped(), "x", entry("link", "skip", "r"));
    let e = refusal(load_data_dir_state(&config));
    assert_eq!(e.code, ErrorCode::InvalidInput);
    assert!(e.message.contains('x'), "{}", e.message);
}

#[test]
fn f23_load_refuses_non_plain_name() {
    let config = with_entry(shipped(), "../x", entry("file", "skip", "r"));
    let e = refusal(load_data_dir_state(&config));
    assert_eq!(e.code, ErrorCode::InvalidInput);
    assert!(e.message.contains("../x"), "{}", e.message);
}

#[test]
fn f23_load_refuses_other_non_plain_names() {
    for name in ["a/b", ".", "..", "a b"] {
        let config = with_entry(shipped(), name, entry("file", "restore", "r"));
        let e = refusal(load_data_dir_state(&config));
        assert_eq!(e.code, ErrorCode::InvalidInput);
        assert!(e.message.contains(name), "{name}: {}", e.message);
    }
    let plain = with_entry(shipped(), "Plain_name-1.x", entry("file", "restore", "r"));
    match load_data_dir_state(&plain) {
        Ok(table) => assert!(table.entries.iter().any(|e| e.name == "Plain_name-1.x")),
        Err(e) => panic!("{e:?}"),
    }
}

#[test]
fn f23_load_refuses_invalid_pattern() {
    let config = with_patterns(shipped(), vec![text("(")]);
    let e = refusal(load_data_dir_state(&config));
    assert_eq!(e.code, ErrorCode::InvalidInput);
    assert!(e.message.contains('('), "{}", e.message);
}

#[test]
fn f23_load_refuses_empty_patterns() {
    let config = with_patterns(shipped(), Vec::new());
    let e = refusal(load_data_dir_state(&config));
    assert_eq!(e.code, ErrorCode::InvalidInput);
    assert!(e.message.contains("transient"), "{}", e.message);
}

#[test]
fn f23_load_refuses_non_array_patterns() {
    let mut config = shipped();
    if let JsonValue::Object(root) = &mut config {
        root.insert(
            "transient".to_string(),
            map(vec![("patterns", text("\\.lock$"))]),
        );
    }
    let e = refusal(load_data_dir_state(&config));
    assert_eq!(e.code, ErrorCode::InvalidInput);
    assert!(e.message.contains("transient"), "{}", e.message);
}

#[test]
fn f23_transient_names_true() {
    let table = table();
    for name in [
        ".lock",
        "images.lock",
        "reservations.jsonl.lock",
        "tasks.json.9f2c.tmp",
        "x.restore-aside",
        "a.json.stale.0a1b2c",
    ] {
        assert!(is_transient_name(&table, name), "{name}");
    }
}

#[test]
fn f23_transient_names_false() {
    let table = table();
    for name in ["tasks.json", "budget", "lock.json", "audit.jsonl"] {
        assert!(!is_transient_name(&table, name), "{name}");
    }
}

#[test]
fn f23_backup_name_restore_files_allowed() {
    let table = table();
    for name in [
        "tasks.json",
        "budget/proj_1/reservations.jsonl",
        "message-failures/m1.json",
        "maintenance-versions.json",
        "service-volume-owners.json",
    ] {
        assert!(backup_name_allowed(&table, name), "{name}");
    }
}

#[test]
fn f23_backup_name_audit_segment_allowed() {
    let table = table();
    assert!(backup_name_allowed(&table, "audit-1-2.jsonl"));
}

#[test]
fn f23_backup_name_wrong_kind_refused() {
    let table = table();
    assert!(!backup_name_allowed(&table, "budget"));
    assert!(!backup_name_allowed(&table, "audit.jsonl/x"));
}

#[test]
fn f23_backup_name_skip_never_unlisted_refused() {
    let table = table();
    for name in ["runner/proj/runner.pid.json", "secret.key", "unknown.json"] {
        assert!(!backup_name_allowed(&table, name), "{name}");
    }
}

#[test]
fn f23_backup_name_escapes_and_odd_segments_refused() {
    let table = table();
    for name in [
        "../tasks.json",
        "budget/../../x",
        "budget//x",
        "budget/a b/x",
    ] {
        assert!(!backup_name_allowed(&table, name), "{name}");
    }
}

#[test]
fn f23_backup_name_transient_refused() {
    let table = table();
    for name in [
        "budget/proj_1/reservations.jsonl.lock",
        "budget/proj_1/x.tmp",
    ] {
        assert!(!backup_name_allowed(&table, name), "{name}");
    }
}

#[test]
fn f23_backup_name_empty_refused() {
    let table = table();
    assert!(!backup_name_allowed(&table, ""));
}

#[test]
fn f23_unclassified_names_sorted() {
    let table = table();
    let names = strings(&[
        "tasks.json",
        "mystery.json",
        "x.lock",
        "y.tmp",
        "runner",
        "budget",
        "zeta",
        "alpha",
    ]);
    assert_eq!(
        unclassified_names(&table, &names),
        strings(&["alpha", "mystery.json", "zeta"])
    );
}

#[test]
fn f23_classify_listed_entry() {
    let table = table();
    let c = classify_data_dir_entry(&table, "tasks.json");
    assert!(!c.transient);
    match c.entry {
        Some(e) => {
            assert!(matches!(e.kind, DataDirEntryKind::File));
            assert!(matches!(e.entry_class, DataDirEntryClass::Restore));
        }
        None => panic!("tasks.json is listed in the shipped config"),
    }
}

#[test]
fn f23_classify_transient_name() {
    let table = table();
    let c = classify_data_dir_entry(&table, "x.lock");
    assert!(c.entry.is_none());
    assert!(c.transient);
}

#[test]
fn f23_classify_unlisted_name() {
    let table = table();
    let c = classify_data_dir_entry(&table, "mystery.json");
    assert!(c.entry.is_none());
    assert!(!c.transient);
}

#[test]
fn edge_load_no_entries_refused() {
    let config = map(vec![("transient", patterns(vec![text("\\.lock$")]))]);
    let e = refusal(load_data_dir_state(&config));
    assert_eq!(e.code, ErrorCode::InvalidInput);
    assert!(e.message.contains("config.entries"), "{}", e.message);
}

#[test]
fn edge_load_extra_top_key_ignored() {
    let mut config = shipped();
    if let JsonValue::Object(root) = &mut config {
        root.insert("note".to_string(), text("ignored"));
    }
    match load_data_dir_state(&config) {
        Ok(table) => assert_eq!(table.entries.len(), ENTRIES.len()),
        Err(e) => panic!("{e:?}"),
    }
}

#[test]
fn edge_load_non_ascii_name_refused() {
    let config = with_entry(shipped(), "\u{e9}.json", entry("file", "restore", "r"));
    let e = refusal(load_data_dir_state(&config));
    assert_eq!(e.code, ErrorCode::InvalidInput);
    assert!(e.message.contains("\u{e9}.json"), "{}", e.message);
}

#[test]
fn edge_empty_table_results() {
    let t = empty_table();
    let c = classify_data_dir_entry(&t, "tasks.json");
    assert!(c.entry.is_none() && !c.transient);
    assert!(is_transient_name(&t, "x.lock"));
    assert!(restore_entries(&t).is_empty());
    assert!(!backup_name_allowed(&t, "tasks.json"));
    assert_eq!(
        unclassified_names(&t, &strings(&["tasks.json"])),
        strings(&["tasks.json"])
    );
}

#[test]
fn edge_classify_blank_and_empty_names_unlisted() {
    let t = table();
    for name in ["", " "] {
        let c = classify_data_dir_entry(&t, name);
        assert!(c.entry.is_none() && !c.transient, "{name:?}");
    }
}

#[test]
fn edge_classify_non_ascii_name_unlisted() {
    let t = table();
    let c = classify_data_dir_entry(&t, "\u{e9}");
    assert!(c.entry.is_none() && !c.transient);
}

#[test]
fn edge_transient_blank_empty_non_ascii() {
    let t = table();
    assert!(!is_transient_name(&t, ""));
    assert!(!is_transient_name(&t, " "));
    assert!(is_transient_name(&t, "\u{e9}.lock"));
}

#[test]
fn edge_transient_shipped_table() {
    let t = table();
    assert!(is_transient_name(&t, "x.lock"));
    assert!(!is_transient_name(&t, "tasks.json"));
}

#[test]
fn edge_backup_shipped_table_allows_restore_files() {
    let t = table();
    assert!(backup_name_allowed(&t, "tasks.json"));
    assert!(backup_name_allowed(&t, "budget/proj_1/reservations.jsonl"));
}

#[test]
fn edge_backup_blank_name_refused() {
    let t = table();
    assert!(!backup_name_allowed(&t, " "));
}

#[test]
fn edge_backup_non_ascii_name_refused() {
    let t = table();
    assert!(!backup_name_allowed(&t, "tasks-\u{e9}.json"));
}

#[test]
fn edge_unclassified_shipped_table() {
    let t = table();
    assert_eq!(
        unclassified_names(&t, &strings(&["mystery.json", "tasks.json"])),
        strings(&["mystery.json"])
    );
}

#[test]
fn edge_unclassified_empty_blank_non_ascii_listed() {
    let t = table();
    assert_eq!(unclassified_names(&t, &[]), Vec::<String>::new());
    assert_eq!(unclassified_names(&t, &strings(&[""])), strings(&[""]));
    assert_eq!(unclassified_names(&t, &strings(&[" "])), strings(&[" "]));
    assert_eq!(
        unclassified_names(&t, &strings(&["\u{e9}"])),
        strings(&["\u{e9}"])
    );
    assert_eq!(
        unclassified_names(&t, &strings(&["tasks.json"])),
        Vec::<String>::new()
    );
}

#[test]
fn edge_unclassified_duplicates_kept() {
    let t = table();
    assert_eq!(
        unclassified_names(&t, &strings(&["b", "a", "b"])),
        strings(&["a", "b", "b"])
    );
}

#[test]
fn edge_load_non_object_refused() {
    for config in [
        text(""),
        JsonValue::Number(JsonNumber::Unsigned(0)),
        JsonValue::Number(JsonNumber::Signed(-1)),
    ] {
        let e = refusal(load_data_dir_state(&config));
        assert_eq!(e.code, ErrorCode::InvalidInput);
        assert!(e.message.contains("config.entries"), "{}", e.message);
    }
}
