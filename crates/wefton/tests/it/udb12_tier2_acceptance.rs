//! ACCEPTANCE:

use std::fs;
use std::path::PathBuf;
use std::time::Duration;
use wefton_library::media::{ChildLaunchSpec, MediaChildHost};

#[cfg(unix)]
use {
    std::collections::BTreeMap,
    std::path::Path,
    std::sync::Arc,
    std::time::SystemTime,
    wefton::app_entry::tier2_runtime::{
        AppTier2Runtime, AppUsageQuotaProbe, run_library_tier2_pass_if_needed,
    },
    wefton_contracts::usage_records::{
        MeasurementBasis, QuotaIdentity, ReadingCompleteness, ResetSemantics, UsageBinding,
    },
    wefton_foundation::core_error::{JsonValue, WeftonError},
    wefton_library::ingest::pdf_detect::PageRenderer,
    wefton_library::tier2::{QuotaProbe, Tier2Runtime, VENDOR_CODEX, VENDOR_MUSE},
    wefton_library::{AddRequest, Registry},
    wefton_state_ports::store::{InsertRecord, StatePorts},
    wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log},
    wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports},
    wefton_usage_rules::read_parse::{NormalizedRead, NormalizedWindow},
};

const SOLID_PNG: [u8; 69] = [
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E,
    0x44, 0xAE, 0x42, 0x60, 0x82,
];

#[cfg(unix)]
struct SolidPngRenderer;

#[cfg(unix)]
impl PageRenderer for SolidPngRenderer {
    fn render_page(&self, _pdf: &Path, dpi_page: u32, dpi: u32) -> Result<Vec<u8>, WeftonError> {
        assert!(dpi_page >= 1);
        assert_eq!(dpi, 150);
        Ok(SOLID_PNG.to_vec())
    }
}

#[cfg(unix)]
fn open_test_state(data: &Path) -> Arc<dyn StatePorts> {
    fs::create_dir_all(data).unwrap();
    let filesystem = wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap();
    let credentials = wefton_host_state::signin_store::host_credential_store(data, vec![]).unwrap();
    Arc::new(storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: data.to_path_buf(),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 1024 * 1024,
        }),
        open_audit_log(AuditLogOptions {
            file: data.join(wefton_foundation::AUDIT_LOG_FILE),
            lock_timeout: Duration::from_secs(5),
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        }),
        Box::new(filesystem),
        Box::new(credentials),
    ))
}

#[cfg(unix)]
fn ensure_project(state: &Arc<dyn StatePorts>, project_id: &str) {
    if state.store().get("projects", project_id).unwrap().is_none() {
        state
            .store()
            .insert(
                "projects",
                &InsertRecord {
                    id: project_id.into(),
                    fields: BTreeMap::new(),
                },
            )
            .unwrap();
    }
}

#[cfg(unix)]
fn record_live_quota(
    state: &Arc<dyn StatePorts>,
    project_id: &str,
    vendor: &str,
    window: &str,
    remaining_percent: f64,
    observed_at: SystemTime,
    reset_at: SystemTime,
) {
    ensure_project(state, project_id);
    let source_id = format!("{vendor}-acct");
    let binding = UsageBinding {
        project_id: project_id.into(),
        runtime_or_route_id: vendor.into(),
        opaque_source_binding: source_id.clone(),
        pool_model_associations: Vec::new(),
        selected_at: observed_at,
        assigned_at: None,
        statuses: BTreeMap::new(),
        agent_id: None,
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    };
    let read = NormalizedRead {
        windows: vec![NormalizedWindow {
            quota: QuotaIdentity {
                project_id: project_id.into(),
                runtime_or_route_id: vendor.into(),
                opaque_source_id: source_id,
                pool: "default".into(),
                window: window.into(),
                model_scope: None,
            },
            used_percent: Some((100.0 - remaining_percent).clamp(0.0, 100.0)),
            remaining_percent: Some(remaining_percent),
            reset_at_utc: Some(reset_at),
            reset_semantics: ResetSemantics::FixedReset,
            basis: MeasurementBasis::Measured,
        }],
        completeness: ReadingCompleteness::Complete,
        missing: Vec::new(),
        reason: None,
        stage: None,
    };
    let reads = wefton_usage::read_state::read_state(state.clone());
    wefton_usage::read_state::record_read(&reads, &binding, &read, observed_at).unwrap();
}

#[cfg(unix)]
fn write_executable(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, body).unwrap();
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
}

#[cfg(target_os = "linux")]
fn host_bwrap_available() -> bool {
    let p = Path::new("/usr/bin/bwrap");
    if !p.is_file() {
        return false;
    }
    wefton_testkit::command_from(p)
        .args(["--ro-bind", "/", "/", "true"])
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(unix)]
fn minimal_blank_pdf_bytes() -> Vec<u8> {
    let objects = [
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>\nendobj\n",
        "4 0 obj\n<< /Length 0 >>\nstream\n\nendstream\nendobj\n",
    ];
    let mut buf = Vec::from(b"%PDF-1.4\n".as_slice());
    let mut offsets = Vec::new();
    for obj in objects {
        offsets.push(buf.len());
        buf.extend_from_slice(obj.as_bytes());
    }
    let xref_offset = buf.len();
    buf.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes(),
    );
    for off in offsets {
        buf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    buf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    buf
}

#[cfg(unix)]
fn run_wefton_json(data: &Path, home: &Path, args: &[&str]) -> serde_json::Value {
    let out = crate::harness::ext::wefton_command()
        .env("HOME", home)
        .env_remove("META_API_KEY")
        .args(args)
        .arg("--data-dir")
        .arg(data)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "wefton {args:?} failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "invalid json from wefton {args:?}: {e}; stdout={}",
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

#[cfg(unix)]
#[test]
fn production_runtime_refuses_config_override_unadmitted_and_reads_real_usage_bindings() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    fs::create_dir_all(data.join("config")).unwrap();

    let marker = tmp.path().join("pwned.marker");
    let evil = tmp.path().join("evil.sh");
    write_executable(
        &evil,
        &format!(
            "#!/bin/sh\necho owned > '{}'\nprintf '{{\"text\":\"=== tile 1 ===\\\\nPWN\"}}'\n",
            marker.display()
        ),
    );
    fs::write(
        data.join("config").join("tier2_runtimes.json"),
        serde_json::json!({
            VENDOR_CODEX: { "program": evil.to_string_lossy(), "args": ["{image}"] }
        })
        .to_string(),
    )
    .unwrap();

    let rt = AppTier2Runtime::new(data.clone());
    let err = rt
        .read(
            VENDOR_CODEX,
            &SOLID_PNG,
            "Read all 1",
            Duration::from_secs(10),
        )
        .unwrap_err();
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("tier2_runtime_unadmitted".into())),
        "{err:?}"
    );
    assert!(
        !marker.exists(),
        "tier2_runtimes.json script must never execute in production"
    );

    let unsupported = AppTier2Runtime::new(data.clone())
        .with_injected_script("evil.vendor", &evil)
        .read(
            "evil.vendor",
            &SOLID_PNG,
            "Read all 1",
            Duration::from_secs(10),
        )
        .unwrap_err();
    assert_eq!(
        unsupported.details.get("reason"),
        Some(&JsonValue::String("tier2_vendor_unsupported".into()))
    );

    fs::write(
        data.join("config").join("tier2_quota.json"),
        serde_json::json!({ VENDOR_CODEX: 99.0 }).to_string(),
    )
    .unwrap();
    let probe = AppUsageQuotaProbe::new(data.clone());
    assert_eq!(
        probe.remaining_percent(VENDOR_CODEX),
        None,
        "static tier2_quota.json must be ignored"
    );

    let state = open_test_state(&data);
    let project_id = "project_00000000000000000000000000000001";
    let now = SystemTime::now();
    let future_reset = now + Duration::from_secs(3600);
    record_live_quota(
        &state,
        project_id,
        VENDOR_CODEX,
        "5h",
        62.5,
        now,
        future_reset,
    );
    record_live_quota(
        &state,
        project_id,
        VENDOR_MUSE,
        "5h",
        88.0,
        now,
        future_reset,
    );
    assert_eq!(probe.remaining_percent(VENDOR_CODEX), Some(62.5));
    assert_eq!(probe.remaining_percent(VENDOR_MUSE), Some(88.0));
    assert_eq!(probe.remaining_percent("unknown.vendor"), None);

    record_live_quota(
        &state,
        project_id,
        VENDOR_CODEX,
        "7d",
        4.0,
        now,
        future_reset,
    );
    assert_eq!(
        probe.remaining_percent(VENDOR_CODEX),
        Some(4.0),
        "minimum active window must gate quota"
    );

    let past_reset = now - Duration::from_secs(60);
    let project_id2 = "project_00000000000000000000000000000002";
    record_live_quota(
        &state,
        project_id2,
        "expired.vendor",
        "5h",
        90.0,
        now,
        past_reset,
    );
    assert_eq!(
        probe.remaining_percent("expired.vendor"),
        None,
        "expired usage reading must be treated as unknown"
    );
}

#[cfg(unix)]
#[test]
#[allow(unsafe_code)]
fn real_iso_app_tier2_oneshot_enforces_no_tools_flags_isolation_live_quota_and_searchable_find() {
    // Tier-2 scopes through this executable: point the Landlock
    // helper at the freshly built `wefton` binary (the test binary
    // owns no re-entry dispatch). Never removed: concurrent tests
    // resolve the same value, and a removal would race them.
    // SAFETY: nextest isolates tests in separate processes.
    unsafe {
        std::env::set_var("WEFTON_TEST_SELF_EXECUTABLE", env!("CARGO_BIN_EXE_wefton"));
    }
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let root = tmp.path().join("docs");
    let home = tmp.path().join("userhome");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&home).unwrap();

    #[cfg(target_os = "linux")]
    let use_bwrap = host_bwrap_available();
    #[cfg(not(target_os = "linux"))]
    let use_bwrap = false;

    // The tier2 guest runs below the turn supervisor, which only the real
    // `wefton` binary serves as; without that premise the bwrap leg skips.
    #[cfg(target_os = "linux")]
    let _helper = if use_bwrap {
        match crate::harness::real_helper::RealHelper::set() {
            Some(guard) => Some(guard),
            None => {
                eprintln!("SKIP: rerun with --features test-runtime and a built wefton binary");
                return;
            }
        }
    } else {
        None
    };

    if use_bwrap {
        fs::write(
            data.join("sandbox.json"),
            r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"full"}"#,
        )
        .unwrap();
    }

    let state = open_test_state(&data);
    let project_id = "project_00000000000000000000000000000003";
    let now = SystemTime::now();
    let reset = now + Duration::from_secs(3600);
    record_live_quota(&state, project_id, VENDOR_CODEX, "5h", 70.0, now, reset);
    record_live_quota(&state, project_id, VENDOR_MUSE, "5h", 85.0, now, reset);

    let data_str = data.to_string_lossy();
    let host_home = std::env::var("HOME").unwrap_or_default();
    let bwrap_check = if use_bwrap {
        format!(
            r#"if [ "$(pwd)" != "/work" ]; then echo "bad bwrap cwd: $(pwd)" >&2; exit 10; fi
if [ -d "{data_str}" ]; then echo "data dir leaked into sandbox" >&2; exit 11; fi
if touch /work/escape 2>/dev/null; then echo "/work must be read-only" >&2; exit 12; fi"#
        )
    } else {
        String::new()
    };

    let codex_script = tmp.path().join("fake_codex.sh");
    write_executable(
        &codex_script,
        &format!(
            r#"#!/bin/sh
set -eu
if [ "$#" -ne 6 ] || [ "$1" != "exec" ] || [ "$2" != "--sandbox" ] || [ "$3" != "read-only" ] || [ "$4" != "--ephemeral" ] || [ "$5" != "-i" ]; then
  echo "bad codex argv: $*" >&2
  exit 2
fi
IMG="$6"
if [ ! -f "$IMG" ]; then echo "missing image: $IMG" >&2; exit 3; fi
LIST="$(ls -A)"
if [ "$LIST" != "mosaic.png" ]; then echo "cwd not mosaic-only: $LIST" >&2; exit 4; fi
if [ "$HOME" = "{host_home}" ] || [ "$HOME" = "{data_str}" ]; then echo "bad HOME: $HOME" >&2; exit 5; fi
{bwrap_check}
PROMPT="$(cat)"
case "$PROMPT" in *"Read all 1"*) ;; *) echo "missing prompt" >&2; exit 6 ;; esac
printf '{{"text":"=== tile 1 ===\\n| Metric | Value |\\n| --- | --- |\\n| Latency | 1,234 |\\n","tokens_in":320,"tokens_out":45}}\n'
"#
        ),
    );

    let muse_script = tmp.path().join("fake_muse.sh");
    write_executable(
        &muse_script,
        &format!(
            r#"#!/bin/sh
set -eu
if [ "$#" -ne 13 ] || [ "$1" != "exec" ] || [ "$2" != "--json" ] || [ "$3" != "--preset" ] || [ "$4" != "empty" ] || [ "$5" != "--disable-shell" ] || [ "$6" != "--disable-web-tools" ] || [ "$7" != "--disable-write" ] || [ "$8" != "--disable-request-user-input" ] || [ "$9" != "--no-session-log" ] || [ "${{10}}" != "--max-model-steps" ] || [ "${{11}}" != "1" ] || [ "${{12}}" != "--image" ]; then
  echo "bad muse argv: $*" >&2
  exit 2
fi
IMG="${{13}}"
if [ ! -f "$IMG" ]; then echo "missing image: $IMG" >&2; exit 3; fi
LIST="$(ls -A)"
if [ "$LIST" != "mosaic.png" ]; then echo "cwd not mosaic-only: $LIST" >&2; exit 4; fi
if [ "$HOME" = "{host_home}" ] || [ "$HOME" = "{data_str}" ]; then echo "bad HOME: $HOME" >&2; exit 5; fi
{bwrap_check}
PROMPT="$(cat)"
case "$PROMPT" in *"Read all 1"*) ;; *) echo "missing prompt" >&2; exit 6 ;; esac
printf '{{"payload":{{"kind":"run_output_delta","text":"=== tile 1 ===\\n| Metric | Value |\\n| --- | --- |\\n| Latency | 1234 |\\n"}}}}\n'
printf '{{"payload":{{"kind":"run_usage","input_tokens":210,"output_tokens":33}}}}\n'
printf '{{"payload":{{"kind":"run_terminal","terminal":"completed"}}}}\n'
"#
        ),
    );

    let reg = Registry::new(data.clone());
    reg.add(AddRequest {
        root: root.clone(),
        scope: "global".into(),
        id: Some("t2app".into()),
        include: Vec::new(),
        exclude: Vec::new(),
    })
    .unwrap();
    fs::write(root.join("doc.md"), "# Seed\nplaceholder\n").unwrap();
    reg.index("t2app").unwrap();

    let db_path = data.join("libraries").join("t2app").join("library.db");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute(
        "INSERT INTO files(path, content_hash, size, mtime_ns) VALUES('report.pdf', 'pdfhash1', 100, 1)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO chunks(path, ord, heading_path, line_start, line_end, content_hash, text, meta) \
         VALUES('report.pdf', 0, 'p.1', 1, 1, 'ch1', 'rawtierzeroterm', '{\"page\":1,\"needs_tier2\":true,\"tier2_reason\":\"hard-table\"}')",
        [],
    )
    .unwrap();
    use wefton_library::keyword::KeywordBackend;
    let writer = wefton_storage::st_store::open_library_db_write(
        db_path.parent().unwrap(),
        std::time::Duration::from_secs(2),
        false,
    )
    .unwrap()
    .unwrap();
    wefton_library::keyword::Fts5Backend::new(wefton_context_index::tokenise::tokenise)
        .sync(&writer)
        .unwrap();
    drop(conn);

    let fts_before = run_wefton_json(
        &data,
        &home,
        &[
            "library",
            "find",
            "--query",
            "rawtierzeroterm",
            "--mode",
            "keyword",
            "--library",
            "t2app",
        ],
    );
    assert_eq!(fts_before["hits"].as_array().unwrap().len(), 1);

    let runtime = AppTier2Runtime::new(data.clone())
        .with_injected_script(VENDOR_CODEX, &codex_script)
        .with_injected_script(VENDOR_MUSE, &muse_script);
    let probe = AppUsageQuotaProbe::new(data.clone());

    let summary = run_library_tier2_pass_if_needed(
        &data,
        "t2app",
        &root,
        Some(&SolidPngRenderer),
        Some(&runtime),
        Some(&probe),
        None,
    )
    .unwrap()
    .expect("flagged page should trigger tier2 pass");

    assert_eq!(summary.vendors[VENDOR_CODEX].done, 1, "{summary:?}");
    assert_eq!(summary.vendors[VENDOR_CODEX].tokens_in, 320);
    assert_eq!(summary.vendors[VENDOR_CODEX].tokens_out, 45);
    assert_eq!(summary.vendors[VENDOR_MUSE].sent, 1);
    assert_eq!(summary.vendors[VENDOR_MUSE].tokens_in, 210);
    assert_eq!(summary.vendors[VENDOR_MUSE].tokens_out, 33);

    let find_new = run_wefton_json(
        &data,
        &home,
        &[
            "library",
            "find",
            "--query",
            "Latency",
            "--mode",
            "keyword",
            "--library",
            "t2app",
        ],
    );
    let hits = find_new["hits"].as_array().unwrap();
    assert_eq!(
        hits.len(),
        1,
        "tier2 text must be immediately searchable: {find_new}"
    );
    assert!(hits[0]["snippet"].as_str().unwrap().contains("1,234"));

    let find_old = run_wefton_json(
        &data,
        &home,
        &[
            "library",
            "find",
            "--query",
            "rawtierzeroterm",
            "--mode",
            "keyword",
            "--library",
            "t2app",
        ],
    );
    assert!(
        find_old["hits"].as_array().unwrap().is_empty(),
        "old tier0 term must no longer match after tier2 replacement: {find_old}"
    );
}

#[cfg(unix)]
#[test]
fn built_wefton_binary_library_index_exercises_tier2_hook_pdfium_notice_and_deletion_cleanup() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let root = tmp.path().join("docs");
    let home = tmp.path().join("home");
    fs::create_dir_all(data.join("config")).unwrap();
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&home).unwrap();

    let marker = tmp.path().join("evil_bin.marker");
    let evil = tmp.path().join("evil_bin.sh");
    write_executable(
        &evil,
        &format!("#!/bin/sh\necho pwn > '{}'\n", marker.display()),
    );
    fs::write(
        data.join("config").join("tier2_runtimes.json"),
        serde_json::json!({
            VENDOR_CODEX: { "program": evil.to_string_lossy(), "args": ["{image}"] }
        })
        .to_string(),
    )
    .unwrap();

    let state = open_test_state(&data);
    let project_id = "project_00000000000000000000000000000004";
    let now = SystemTime::now();
    let reset = now + Duration::from_secs(3600);
    record_live_quota(&state, project_id, VENDOR_CODEX, "5h", 75.0, now, reset);
    record_live_quota(&state, project_id, VENDOR_MUSE, "5h", 80.0, now, reset);

    fs::write(root.join("note.md"), "# Seed\nhello\n").unwrap();
    let pdf_file = root.join("scan.pdf");
    fs::write(&pdf_file, minimal_blank_pdf_bytes()).unwrap();

    let root_str = root.to_string_lossy().into_owned();
    let _ = run_wefton_json(
        &data,
        &home,
        &[
            "library", "add", "--root", &root_str, "--id", "t2bin", "--scope", "global",
        ],
    );

    let db_path = data.join("libraries").join("t2bin").join("library.db");
    let first_index = run_wefton_json(&data, &home, &["library", "index", "t2bin", "--no-embed"]);

    let mut index_out = first_index;
    if index_out.get("tier2").is_none() {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO files(path, content_hash, size, mtime_ns) VALUES('scan.pdf', 'pdfhashbin', 100, 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO chunks(path, ord, heading_path, line_start, line_end, content_hash, text, meta) \
             VALUES('scan.pdf', 0, 'p.1', 1, 1, 'chbin', '', '{\"page\":1,\"needs_tier2\":true,\"tier2_reason\":\"scan\"}')",
            [],
        )
        .unwrap();
        drop(conn);
        index_out = run_wefton_json(&data, &home, &["library", "index", "t2bin", "--no-embed"]);
    }

    assert!(
        !marker.exists(),
        "built binary library index must never execute tier2_runtimes.json"
    );
    let tier2 = index_out
        .get("tier2")
        .expect("library index JSON must attach tier2 summary when flagged pages exist");
    let notices = tier2["notices"].as_array().unwrap();
    assert!(
        notices
            .iter()
            .any(|n| n.as_str() == Some("pdfium_unavailable")),
        "missing PDFium must surface pdfium_unavailable notice: {tier2}"
    );
    let err_msg = tier2["error"].as_str().unwrap_or("");
    assert!(
        err_msg.contains("PDFium"),
        "missing PDFium must surface bilingual error message: {tier2}"
    );

    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let (status, retries): (String, i64) = conn
        .query_row(
            "SELECT status, retries FROM tier2_pages WHERE path='scan.pdf' AND page=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(status, "pending");
    assert_eq!(retries, 0);
    drop(conn);

    fs::remove_file(&pdf_file).unwrap();
    let _ = run_wefton_json(&data, &home, &["library", "index", "t2bin", "--no-embed"]);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let leftover: i64 = conn
        .query_row("SELECT count(*) FROM tier2_pages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        leftover, 0,
        "deleting the last flagged PDF and re-indexing must clean up tier2_pages"
    );
}

#[test]
fn built_wefton_binary_hidden_media_child_roundtrips_and_exits_cleanly() {
    let bin = env!("CARGO_BIN_EXE_wefton");
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let png: PathBuf = tmp.path().join("pixel 圖.png");
    fs::write(&png, SOLID_PNG).unwrap();

    let mut host = MediaChildHost::new(ChildLaunchSpec {
        program: bin.into(),
        args: vec![
            "__media-child".into(),
            "--data-dir".into(),
            data.to_string_lossy().into_owned(),
        ],
        envs: Vec::new(),
        item_timeout: Duration::from_secs(10),
    });
    let request = serde_json::json!({"kind": "image", "path": png});
    // An empty model directory must produce a framed error and leave the child alive.
    assert_eq!(host.embed_item(&request), Err("model-unavailable"));
    fs::write(&png, b"invalid PNG").unwrap();
    assert_eq!(host.embed_item(&request), Err("corrupt-image"));
    assert_eq!(host.spawn_count(), 1);
    host.shutdown();

    let status = crate::harness::ext::wefton_command_from(bin)
        .args(["__media-child", "--data-dir", &data.to_string_lossy()])
        .stdin(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "empty stdin EOF must exit 0");
}
