#[path = "u_c4_usage_a_pool_sources/fs_stub.rs"]
mod fs_stub;

include!("common/pool_sources_fakes.rs");

use crate::budget_fakes;

fn worker_bound_fixture() -> wefton_usage::pool_sources::PoolSources {
    let mut agents = budget_fakes::agents(Vec::new(), None);
    agents.roles.insert("worker".into(), "worker".into());
    fixture().with_agents(Arc::new(agents))
}

#[test]
fn u9_pool_sources_agent_refused() {
    let src = worker_bound_fixture();
    let request = PoolSourcesRequest {
        pool: "openai".into(),
        data_dir: vec![PathBuf::from("/tmp/source")],
        state_dir: None,
        actor: "agent:worker".into(),
    };
    let err = match set_pool_sources(&src, &request) {
        Ok(_) => panic!("agent accepted"),
        Err(error) => error,
    };
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(reason(&err), Some("leader_required"));
}

#[test]
fn u9_calibrate_agent_refused() {
    let src = worker_bound_fixture();
    let request = CalibrateRequest {
        pool: "openai".into(),
        window: "weekly".into(),
        used_percent: 50.0,
        model: None,
        resets_at: None,
        actor: "agent:worker".into(),
    };
    let err = match calibrate(&src, &request, std::time::SystemTime::UNIX_EPOCH) {
        Ok(_) => panic!("agent accepted"),
        Err(error) => error,
    };
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(reason(&err), Some("leader_required"));
}

#[test]
fn u9_pool_sources_binds_ports() {
    let store = Arc::new(MemStore::new());
    let src = pool_sources(Arc::new(MemPorts { store }), Arc::new(MemFs));
    let view = wefton_usage::pool_sources::show_pool_sources(&src, "openai", "human:alice")
        .expect("constructed owner is bound to its state port");
    assert!(view.sources.is_empty());
}

#[test]
fn u9_calibrate_empty_actor_refused() {
    let src = fixture();
    let request = CalibrateRequest {
        pool: "openai".into(),
        window: "weekly".into(),
        used_percent: 50.0,
        model: None,
        resets_at: None,
        actor: String::new(),
    };
    let err = match calibrate(&src, &request, std::time::SystemTime::UNIX_EPOCH) {
        Ok(_) => panic!("empty actor accepted"),
        Err(error) => error,
    };
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(reason(&err), Some("leader_required"));
}

#[test]
fn u9_calibrate_valid_actor_unknown_pool() {
    let src = fixture();
    let request = CalibrateRequest {
        pool: "openai".into(),
        window: "weekly".into(),
        used_percent: 50.0,
        model: None,
        resets_at: None,
        actor: "human:alice".into(),
    };
    let err = match calibrate(&src, &request, std::time::SystemTime::UNIX_EPOCH) {
        Ok(_) => panic!("unknown pool accepted"),
        Err(error) => error,
    };
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.details.is_empty());
}

#[test]
fn u9_read_pool_source_returns_audit_records() {
    let active = br#"{"seq":2,"ts":"1970-01-01T00:00:01Z","actor":"human:alice","action":"session.turn","scope":null,"correlation_id":null,"data":{"usage_pools":["openai"],"usage_pools_unknown":[],"usage_counts":{"total_count":42},"usage_model":"gpt-test"},"prev_hash":"one","hash":"two"}"#.to_vec();
    let archived = br#"{"seq":1,"ts":"1970-01-01T00:00:00Z","actor":"human:alice","action":"session.turn","scope":null,"correlation_id":null,"data":{"usage_pools":["openai"],"usage_pools_unknown":[],"usage_counts":{"total_count":9},"usage_model":"gpt-test"},"prev_hash":"zero","hash":"one"}"#.to_vec();
    let fixture = Arc::new(AuditFixture {
        active,
        archived: BTreeMap::from([(PathBuf::from("audit-1-1.jsonl"), archived)]),
    });
    let fs = Arc::new(AuditFixtureFs(fixture));
    let store = Arc::new(MemStore::new());
    let _ = store.insert(
        "usage_pool_sources",
        &InsertRecord {
            id: "machine".into(),
            fields: BTreeMap::from([
                ("version".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
                (
                    "pools".into(),
                    JsonValue::Object(BTreeMap::from([(
                        "openai".into(),
                        JsonValue::Array(vec![JsonValue::String("/external".into())]),
                    )])),
                ),
            ]),
        },
    );
    let src = pool_sources(Arc::new(MemPorts { store }), fs);
    let records =
        wefton_usage::pool_sources::read_pool_source(&src, std::path::Path::new("/external"))
            .expect("read external audit records");
    let expected_record = AuditRecord {
        seq: 2,
        ts: std::time::UNIX_EPOCH + std::time::Duration::from_secs(1),
        actor: "human:alice".into(),
        action: "session.turn".into(),
        scope: JsonValue::Null,
        correlation_id: JsonValue::Null,
        data: JsonValue::Object(BTreeMap::from([
            (
                "usage_pools".into(),
                JsonValue::Array(vec![JsonValue::String("openai".into())]),
            ),
            ("usage_pools_unknown".into(), JsonValue::Array(Vec::new())),
            (
                "usage_counts".into(),
                JsonValue::Object(BTreeMap::from([(
                    "total_count".into(),
                    JsonValue::Number(JsonNumber::Unsigned(42)),
                )])),
            ),
            ("usage_model".into(), JsonValue::String("gpt-test".into())),
        ])),
        prev_hash: "one".into(),
        hash: "two".into(),
        raw: wefton_foundation::core_error::JsonValue::Null,
    };
    let archived_record = AuditRecord {
        seq: 1,
        ts: std::time::SystemTime::UNIX_EPOCH,
        actor: "human:alice".into(),
        action: "session.turn".into(),
        scope: JsonValue::Null,
        correlation_id: JsonValue::Null,
        data: JsonValue::Object(BTreeMap::from([
            (
                "usage_pools".into(),
                JsonValue::Array(vec![JsonValue::String("openai".into())]),
            ),
            ("usage_pools_unknown".into(), JsonValue::Array(Vec::new())),
            (
                "usage_counts".into(),
                JsonValue::Object(BTreeMap::from([(
                    "total_count".into(),
                    JsonValue::Number(JsonNumber::Unsigned(9)),
                )])),
            ),
            ("usage_model".into(), JsonValue::String("gpt-test".into())),
        ])),
        prev_hash: "zero".into(),
        hash: "one".into(),
        raw: wefton_foundation::core_error::JsonValue::Null,
    };
    let fixture_raw = |mut record: AuditRecord, ts: &str| {
        record.raw = JsonValue::Object(BTreeMap::from([
            (
                "seq".into(),
                JsonValue::Number(JsonNumber::Unsigned(record.seq)),
            ),
            ("ts".into(), JsonValue::String(ts.into())),
            ("actor".into(), JsonValue::String(record.actor.clone())),
            ("action".into(), JsonValue::String(record.action.clone())),
            ("scope".into(), record.scope.clone()),
            ("correlation_id".into(), record.correlation_id.clone()),
            ("data".into(), record.data.clone()),
            (
                "prev_hash".into(),
                JsonValue::String(record.prev_hash.clone()),
            ),
            ("hash".into(), JsonValue::String(record.hash.clone())),
        ]));
        record
    };
    let archived_record = fixture_raw(archived_record, "1970-01-01T00:00:00Z");
    let expected_record = fixture_raw(expected_record, "1970-01-01T00:00:01Z");
    assert!(records == vec![archived_record, expected_record]);
    let readings =
        wefton_usage::pool_sources::source_readings(&src, "openai").expect("read source events");
    assert_eq!(readings.len(), 2);
    assert!(readings[0].local);
    assert_eq!(readings[0].events.len(), 1);
    assert!(!readings[1].local);
    assert_eq!(readings[1].events.len(), 2);
    assert_eq!(readings[1].events[0].total_count, Some(9));
    assert_eq!(readings[1].events[1].total_count, Some(42));
}

#[test]
fn u9_unset_empty_sources() {
    let store = Arc::new(MemStore::new());
    let paths = JsonValue::Object(BTreeMap::from([
        (
            "openai".into(),
            JsonValue::Array(vec![JsonValue::String("/ext".into())]),
        ),
        (
            "other".into(),
            JsonValue::Array(vec![JsonValue::String("/other".into())]),
        ),
    ]));
    let _ = store.insert(
        "usage_pool_sources",
        &InsertRecord {
            id: "machine".into(),
            fields: BTreeMap::from([
                ("version".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
                ("pools".into(), paths),
            ]),
        },
    );
    let ports = Arc::new(MemPorts { store });
    let src = pool_sources(ports, Arc::new(MemFs));
    let view = unset_pool_sources(&src, "openai", "human:alice").expect("unset");
    assert_eq!(view.pool, "openai");
    assert!(view.sources.is_empty());
    assert_eq!(view.sources.len(), 0);
    let shown = wefton_usage::pool_sources::show_pool_sources(&src, "openai", "human:alice")
        .expect("show unset pool");
    assert!(shown.sources.is_empty());
    let other = wefton_usage::pool_sources::show_pool_sources(&src, "other", "human:alice")
        .expect("show other pool");
    assert_eq!(other.sources, vec![PathBuf::from("/other")]);
}

#[test]
fn updated_port_fakes_return_fixed_results() {
    let path = std::path::Path::new("fixture");
    let audit = MemAudit;
    assert!(matches!(audit.read_tail(1, &mut |_| {}), Ok(rows) if rows.is_empty()));
    assert!(matches!(audit.read_since(0, &mut |_| {}), Ok(rows) if rows.len() == 1));
    let fs = MemFs;
    assert!(matches!(fs.entry_stat(path), Err(error) if error.code == ErrorCode::Unsupported));
    assert!(matches!(fs.real_path(path), Err(error) if error.code == ErrorCode::Unsupported));
    assert!(matches!(fs.readable_dir(path), Ok(false)));
    let ports = MemPorts {
        store: Arc::new(MemStore::new()),
    };
    assert!(
        matches!(ports.project_store("project"), Err(error) if error.code == ErrorCode::Unsupported)
    );
    let boundary = AuditFixtureBoundary(
        Arc::new(AuditFixture {
            active: Vec::new(),
            archived: BTreeMap::new(),
        }),
        Mutex::new(0),
    );
    assert!(matches!(boundary.read_link(path), Err(error) if error.code == ErrorCode::Unsupported));
    assert!(
        matches!(boundary.create_symlink(path, path, false), Err(error) if error.code == ErrorCode::Unsupported)
    );
    assert!(
        matches!(boundary.remove_link(path), Err(error) if error.code == ErrorCode::Unsupported)
    );
    assert!(
        matches!(boundary.remove_tree(path), Err(error) if error.code == ErrorCode::Unsupported)
    );
}

#[test]
fn set_sources_human_saves_and_returns_paths() {
    let src = fixture();
    let request = PoolSourcesRequest {
        pool: "openai".into(),
        data_dir: vec![PathBuf::from("/tmp/source")],
        state_dir: None,
        actor: "human:alice".into(),
    };
    let view = set_pool_sources(&src, &request).expect("human set succeeds");
    assert_eq!(view.sources, request.data_dir);
    let stored = wefton_usage::pool_sources::show_pool_sources(&src, "openai", "human:alice")
        .expect("stored sources");
    assert_eq!(stored.sources, request.data_dir);
}

#[test]
fn set_sources_empty_list_is_refused() {
    let src = fixture();
    let request = PoolSourcesRequest {
        pool: "openai".into(),
        data_dir: Vec::new(),
        state_dir: None,
        actor: "human:alice".into(),
    };
    let error = match set_pool_sources(&src, &request) {
        Ok(_) => panic!("empty list refused"),
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn set_sources_deduplicates_paths() {
    let src = fixture();
    let path = PathBuf::from("/tmp/source");
    let request = PoolSourcesRequest {
        pool: "openai".into(),
        data_dir: vec![path.clone(), path.clone()],
        state_dir: None,
        actor: "human:alice".into(),
    };
    let view = set_pool_sources(&src, &request).expect("duplicate sources");
    assert_eq!(view.sources, vec![path.clone()]);
    let stored = wefton_usage::pool_sources::show_pool_sources(&src, "openai", "human:alice")
        .expect("stored sources");
    assert_eq!(stored.sources, vec![path]);
}

#[test]
fn set_sources_rejects_directory_as_audit_log() {
    let src = fixture();
    let request = PoolSourcesRequest {
        pool: "openai".into(),
        data_dir: vec![PathBuf::from("/directory-log")],
        state_dir: None,
        actor: "human:alice".into(),
    };
    let error = match set_pool_sources(&src, &request) {
        Ok(_) => panic!("directory refused"),
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
}

#[test]
fn set_sources_rejects_unreadable_audit_log() {
    let fs = AuditFixtureFs(Arc::new(AuditFixture {
        active: b"unreadable".to_vec(),
        archived: BTreeMap::new(),
    }));
    let src = pool_sources(
        Arc::new(MemPorts {
            store: Arc::new(MemStore::new()),
        }),
        Arc::new(fs),
    );
    let request = PoolSourcesRequest {
        pool: "openai".into(),
        data_dir: vec![PathBuf::from("/tmp/source")],
        state_dir: None,
        actor: "human:alice".into(),
    };
    let error = match set_pool_sources(&src, &request) {
        Ok(_) => panic!("unreadable log refused"),
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::Unsupported);
}

#[test]
fn read_source_propagates_unreadable_error() {
    let src = fixture();
    let error = match wefton_usage::pool_sources::read_pool_source(
        &src,
        std::path::Path::new("/directory-log"),
    ) {
        Ok(_) => panic!("directory log was accepted"),
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
}

#[test]
fn read_source_accepts_readable_empty_log() {
    let src = fixture();
    let records =
        wefton_usage::pool_sources::read_pool_source(&src, std::path::Path::new("/tmp/source"))
            .expect("readable log");
    assert!(records.is_empty());
}

#[test]
fn estimated_rows_with_empty_catalog_is_empty() {
    let rows =
        wefton_usage::pool_sources::estimated_rows(&fixture(), std::time::SystemTime::UNIX_EPOCH)
            .expect("empty catalog");
    assert!(rows.is_empty());
}

#[test]
fn source_readings_includes_local_when_pool_has_no_external_sources() {
    let rows =
        wefton_usage::pool_sources::source_readings(&fixture(), "openai").expect("local source");
    assert_eq!(rows.len(), 1);
    assert!(rows[0].local);
    assert_eq!(rows[0].events.len(), 1);
    assert!(rows[0].warning.is_none());
}

#[test]
fn edge_unset_human_control() {
    let src = fixture();
    let view = unset_pool_sources(&src, "openai", "human:alice").expect("human unset");
    assert!(view.sources.is_empty());
}

#[test]
fn edge_show_human_control() {
    let src = fixture();
    let view = wefton_usage::pool_sources::show_pool_sources(&src, "openai", "human:alice")
        .expect("human show");
    assert!(view.sources.is_empty());
}

#[test]
fn edge_set_empty_actor() {
    let request = PoolSourcesRequest {
        pool: "openai".into(),
        data_dir: vec![PathBuf::from("/tmp/source")],
        state_dir: None,
        actor: String::new(),
    };
    assert!(matches!(set_pool_sources(&fixture(), &request), Err(error)
        if error.code == ErrorCode::Forbidden && reason(&error) == Some("leader_required")));
}

#[test]
fn edge_set_whitespace_actor() {
    let request = PoolSourcesRequest {
        pool: "openai".into(),
        data_dir: vec![PathBuf::from("/tmp/source")],
        state_dir: None,
        actor: " ".into(),
    };
    assert!(matches!(set_pool_sources(&fixture(), &request), Err(error)
        if error.code == ErrorCode::Forbidden && reason(&error) == Some("leader_required")));
}

#[test]
fn edge_show_empty_actor() {
    assert!(
        matches!(wefton_usage::pool_sources::show_pool_sources(&fixture(), "openai", ""), Err(error)
        if error.code == ErrorCode::Forbidden && reason(&error) == Some("leader_required"))
    );
}

#[test]
fn edge_show_whitespace_actor() {
    assert!(
        matches!(wefton_usage::pool_sources::show_pool_sources(&fixture(), "openai", " "), Err(error)
        if error.code == ErrorCode::Forbidden && reason(&error) == Some("leader_required"))
    );
}

#[test]
fn edge_unset_empty_actor() {
    assert!(
        matches!(unset_pool_sources(&fixture(), "openai", ""), Err(error)
        if error.code == ErrorCode::Forbidden && reason(&error) == Some("leader_required"))
    );
}

#[test]
fn edge_unset_whitespace_actor() {
    assert!(
        matches!(unset_pool_sources(&fixture(), "openai", " "), Err(error)
        if error.code == ErrorCode::Forbidden && reason(&error) == Some("leader_required"))
    );
}

#[test]
fn edge_calibrate_whitespace_actor() {
    let request = CalibrateRequest {
        pool: "openai".into(),
        window: "weekly".into(),
        used_percent: 50.0,
        model: None,
        resets_at: None,
        actor: " ".into(),
    };
    assert!(
        matches!(calibrate(&fixture(), &request, std::time::SystemTime::UNIX_EPOCH), Err(error)
        if error.code == ErrorCode::Forbidden && reason(&error) == Some("leader_required"))
    );
}

fn fixture_record(seq: u64, data: &str) -> String {
    format!(
        r#"{{"seq":{seq},"ts":"1970-01-01T00:00:00Z","actor":"human:alice","action":"session.turn","scope":null,"correlation_id":null,"data":"{data}","prev_hash":"h","hash":"h"}}"#
    )
}

fn source_with_segments(
    active: Vec<u8>,
    segments: BTreeMap<PathBuf, Vec<u8>>,
) -> wefton_usage::pool_sources::PoolSources {
    let fs = AuditFixtureFs(Arc::new(AuditFixture {
        active,
        archived: segments,
    }));
    pool_sources(
        Arc::new(MemPorts {
            store: Arc::new(MemStore::new()),
        }),
        Arc::new(fs),
    )
}

#[test]
fn u9_read_pool_source_reads_root_sealed_segment() {
    let root = format!("{}\n{}", fixture_record(1, "a"), fixture_record(2, "b"));
    let src = source_with_segments(
        fixture_record(3, "c").into_bytes(),
        BTreeMap::from([(PathBuf::from("root/audit-1-2.jsonl"), root.into_bytes())]),
    );
    let records =
        wefton_usage::pool_sources::read_pool_source(&src, std::path::Path::new("/external"))
            .expect("read root and active segments");
    assert_eq!(
        records.iter().map(|record| record.seq).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
}

#[test]
fn u9_read_pool_source_refuses_changed_listing() {
    let src = source_with_segments(
        fixture_record(3, "c").into_bytes(),
        BTreeMap::from([(PathBuf::from("__change__"), Vec::new())]),
    );
    let error =
        match wefton_usage::pool_sources::read_pool_source(&src, std::path::Path::new("/external"))
        {
            Ok(_) => panic!("changed source accepted"),
            Err(error) => error,
        };
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
}

#[test]
fn set_sources_deduplicates_resolved_aliases() {
    let src = fixture();
    let request = PoolSourcesRequest {
        pool: "openai".into(),
        data_dir: vec![PathBuf::from("/tmp/source"), PathBuf::from("/tmp/alias")],
        state_dir: None,
        actor: "human:alice".into(),
    };
    let view = set_pool_sources(&src, &request).expect("resolved sources");
    assert_eq!(view.sources, vec![PathBuf::from("/tmp/source")]);
    let shown = wefton_usage::pool_sources::show_pool_sources(&src, "openai", "human:alice")
        .expect("stored resolved sources");
    assert_eq!(shown.sources, vec![PathBuf::from("/tmp/source")]);
}

#[test]
fn read_source_parses_large_non_ascii_record() {
    let payload = "池".repeat(350_000);
    let src = source_with_segments(fixture_record(1, &payload).into_bytes(), BTreeMap::new());
    let records =
        wefton_usage::pool_sources::read_pool_source(&src, std::path::Path::new("/external"))
            .expect("read large unicode record");
    assert_eq!(records.len(), 1);
    assert!(records[0].data == JsonValue::String(payload));
}

#[test]
fn active_and_legacy_sources_are_read_and_missing_is_refused() {
    for path in ["/active 空", "/legacy 空"] {
        let active = br#"{"seq":1,"ts":"1970-01-01T00:00:00Z","actor":"human","action":"test","scope":null,"correlation_id":null,"data":null,"prev_hash":"zero","hash":"one"}"#.to_vec();
        let fs = Arc::new(AuditFixtureFs(Arc::new(AuditFixture {
            active,
            archived: BTreeMap::new(),
        })));
        let src = pool_sources(
            Arc::new(MemPorts {
                store: Arc::new(MemStore::new()),
            }),
            fs,
        );
        let request = PoolSourcesRequest {
            pool: "openai".into(),
            data_dir: vec![PathBuf::from(path)],
            state_dir: None,
            actor: "human:alice".into(),
        };
        set_pool_sources(&src, &request).unwrap();
        let records =
            wefton_usage::pool_sources::read_pool_source(&src, std::path::Path::new(path)).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].seq, 1);
    }
    let src = fixture();
    let request = PoolSourcesRequest {
        pool: "openai".into(),
        data_dir: vec![PathBuf::from("/neither 空")],
        state_dir: None,
        actor: "human:alice".into(),
    };
    assert!(set_pool_sources(&src, &request).is_err());
}
