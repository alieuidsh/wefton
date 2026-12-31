use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};
use wefton_agents::runtime_caps::{
    FolderRef, FolderScope, MatrixLevel, MatrixRecord, ModeProbe, ModeRecord, ProbeContext,
    ProbeMode, discover_folders, fresh_interval_days, invalidate_on_change, is_fresh,
    mode_probe_seconds, onboarding_bound_minutes, plugin_level, probe, report_ttl_ceiling_days,
    split_skills_dir_list,
};
use wefton_contracts::proto_vocab::CapabilityLevel;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn mode_key(mode: &ProbeMode) -> String {
    match mode {
        ProbeMode::Steering => "steering",
        ProbeMode::OneShot => "one-shot",
        ProbeMode::Persistent => "persistent",
        ProbeMode::Resume => "resume",
        ProbeMode::ModelListing => "model-listing",
        ProbeMode::UsageReading => "usage-reading",
        ProbeMode::SkillFolders => "skill-folders",
    }
    .to_string()
}

fn test_context() -> ProbeContext {
    ProbeContext {
        runtime: "test-runtime".to_string(),
        version_hash: "vhash-1".to_string(),
        manifest_revision: "mrev-1".to_string(),
        mode: "exec".to_string(),
        protocol_version: Some("1".to_string()),
        os: "linux".to_string(),
        arch: "x86_64".to_string(),
        isolation_profile: "default".to_string(),
        auth_principal: "principal-1".to_string(),
        model: Some("model-a".to_string()),
        effort: Some("low".to_string()),
    }
}

fn base_time() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000)
}

fn fresh_expires() -> SystemTime {
    base_time() + Duration::from_secs(7 * 86400)
}

fn signal_error(code: ErrorCode, message: &str, signal: &str) -> WeftonError {
    let mut error = scripted_error(code, message);
    error.details.insert(
        "probe_signal".to_string(),
        JsonValue::String(signal.to_string()),
    );
    error
}

fn scripted_error(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

fn default_evidence(mode: &ProbeMode) -> Vec<String> {
    match mode {
        ProbeMode::Steering => vec!["S13A-STEER:U".to_string()],
        ProbeMode::Resume => vec![
            "session-continuity:sess-1".to_string(),
            "no-handshake".to_string(),
        ],
        ProbeMode::UsageReading => {
            vec!["used_percent:62".to_string(), "tokens:123".to_string()]
        }
        _ => vec![format!("fixture:{}", mode_key(mode))],
    }
}

fn default_sources(mode: &ProbeMode) -> Vec<String> {
    match mode {
        ProbeMode::UsageReading => {
            vec!["source:login-alice".to_string(), "login:alice".to_string()]
        }
        _ => vec!["fixture".to_string()],
    }
}

struct ScriptedProbe {
    calls: RefCell<Vec<String>>,
    deadlines: RefCell<Vec<u64>>,
    levels: RefCell<BTreeMap<String, MatrixLevel>>,
    reasons: RefCell<BTreeMap<String, String>>,
    errors: RefCell<BTreeMap<String, WeftonError>>,
    folders: RefCell<Vec<FolderRef>>,
    folders_error: RefCell<Option<WeftonError>>,
    steering_by_mode: RefCell<BTreeMap<String, MatrixLevel>>,
    sessions_created: Cell<u64>,
    closed: Cell<bool>,
    spawned_children: Cell<u64>,
    track_children: Cell<bool>,
    expires_override: Cell<Option<SystemTime>>,
}

impl ScriptedProbe {
    fn all_native() -> ScriptedProbe {
        ScriptedProbe {
            calls: RefCell::new(Vec::new()),
            deadlines: RefCell::new(Vec::new()),
            levels: RefCell::new(BTreeMap::new()),
            reasons: RefCell::new(BTreeMap::new()),
            errors: RefCell::new(BTreeMap::new()),
            folders: RefCell::new(Vec::new()),
            folders_error: RefCell::new(None),
            steering_by_mode: RefCell::new(BTreeMap::new()),
            sessions_created: Cell::new(0),
            closed: Cell::new(false),
            spawned_children: Cell::new(0),
            track_children: Cell::new(false),
            expires_override: Cell::new(None),
        }
    }

    fn set_error(&self, mode: ProbeMode, error: WeftonError) {
        self.errors.borrow_mut().insert(mode_key(&mode), error);
    }

    fn set_level(&self, mode: ProbeMode, level: MatrixLevel) {
        self.levels.borrow_mut().insert(mode_key(&mode), level);
    }

    fn set_reason(&self, mode: ProbeMode, reason: &str) {
        self.reasons
            .borrow_mut()
            .insert(mode_key(&mode), reason.to_string());
    }

    fn set_folders(&self, folders: Vec<FolderRef>) {
        *self.folders.borrow_mut() = folders;
    }

    fn test_folder(path: &str, provenance: &str, writable: bool) -> FolderRef {
        FolderRef {
            path: path.to_string(),
            scope: FolderScope::User,
            provenance: provenance.to_string(),
            exists: true,
            writable,
        }
    }
}

impl ModeProbe for ScriptedProbe {
    fn probe_mode(
        &self,
        context: &ProbeContext,
        mode: ProbeMode,
        deadline: Duration,
    ) -> Result<ModeRecord, WeftonError> {
        let key = mode_key(&mode);
        self.calls.borrow_mut().push(key.clone());
        self.deadlines.borrow_mut().push(deadline.as_secs());
        if self.track_children.get() {
            self.spawned_children.set(self.spawned_children.get() + 1);
        }
        if let Some(error) = self.errors.borrow().get(&key).cloned() {
            if error.code == ErrorCode::Unsupported {
                self.closed.set(true);
            }
            return Err(error);
        }
        self.sessions_created.set(self.sessions_created.get() + 1);
        let configured = self.levels.borrow().get(&key).cloned();
        let transport = self.steering_by_mode.borrow().get(&context.mode).cloned();
        let level = if key == "steering" {
            transport.or(configured).unwrap_or(MatrixLevel::Native)
        } else {
            configured.unwrap_or(MatrixLevel::Native)
        };
        Ok(ModeRecord {
            sources: default_sources(&mode),
            evidence_refs: default_evidence(&mode),
            reason: self.reasons.borrow().get(&key).cloned(),
            tested_at: base_time(),
            expires_at: self.expires_override.get().unwrap_or_else(fresh_expires),
            level,
            mode,
        })
    }

    fn folders(&self, _context: &ProbeContext) -> Result<Vec<FolderRef>, WeftonError> {
        if let Some(error) = self.folders_error.borrow().clone() {
            return Err(error);
        }
        Ok(self.folders.borrow().clone())
    }
}

fn levels_of(matrix: &MatrixRecord) -> Vec<MatrixLevel> {
    matrix
        .modes
        .iter()
        .map(|record| record.level.clone())
        .collect()
}

fn level_of(matrix: &MatrixRecord, mode: &ProbeMode) -> Option<MatrixLevel> {
    matrix
        .modes
        .iter()
        .find(|record| record.mode == *mode)
        .map(|record| record.level.clone())
}

fn reason_of(matrix: &MatrixRecord, mode: &ProbeMode) -> Option<String> {
    matrix
        .modes
        .iter()
        .find(|record| record.mode == *mode)
        .and_then(|record| record.reason.clone())
}

#[test]
fn f5_runtime_caps_level_native() {
    assert_eq!(plugin_level(MatrixLevel::Native), CapabilityLevel::Native);
}

#[test]
fn f5_runtime_caps_level_partial() {
    assert_eq!(
        plugin_level(MatrixLevel::Partial),
        CapabilityLevel::Emulated
    );
}

#[test]
fn f5_runtime_caps_level_absent() {
    assert_eq!(
        plugin_level(MatrixLevel::Absent),
        CapabilityLevel::Unsupported
    );
}

#[test]
fn f5_runtime_caps_level_unverified() {
    assert_eq!(
        plugin_level(MatrixLevel::Unverified),
        CapabilityLevel::Unknown
    );
}

#[test]
fn f5_runtime_caps_mode_timeout() {
    assert_eq!(mode_probe_seconds(), 60);
}

#[test]
fn f5_runtime_caps_onboarding_bound() {
    assert_eq!(onboarding_bound_minutes(), 10);
}

#[test]
fn f5_runtime_caps_fresh_interval() {
    assert_eq!(fresh_interval_days(), 7);
}

#[test]
fn f5_runtime_caps_report_ceiling() {
    assert_eq!(report_ttl_ceiling_days(), 30);
}

#[test]
fn f5_runtime_caps_failed_steer() {
    let adapter = ScriptedProbe::all_native();
    adapter.set_error(
        ProbeMode::Steering,
        scripted_error(
            ErrorCode::InvalidInput,
            "steer assertion failed: marker missing",
        ),
    );
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(
        level_of(&matrix, &ProbeMode::Steering),
        Some(MatrixLevel::Unverified)
    );
    assert_eq!(
        reason_of(&matrix, &ProbeMode::Steering),
        Some("steer assertion failed: marker missing".to_string())
    );
    assert_eq!(
        level_of(&matrix, &ProbeMode::OneShot),
        Some(MatrixLevel::Native)
    );
    assert_eq!(
        level_of(&matrix, &ProbeMode::Persistent),
        Some(MatrixLevel::Native)
    );
    assert_eq!(
        level_of(&matrix, &ProbeMode::Resume),
        Some(MatrixLevel::Native)
    );
    assert_eq!(
        level_of(&matrix, &ProbeMode::ModelListing),
        Some(MatrixLevel::Native)
    );
    assert_eq!(
        level_of(&matrix, &ProbeMode::UsageReading),
        Some(MatrixLevel::Native)
    );
    assert_eq!(
        level_of(&matrix, &ProbeMode::SkillFolders),
        Some(MatrixLevel::Native)
    );
    assert_eq!(adapter.calls.borrow().len(), 7);
}

#[test]
fn f5_runtime_caps_unattempted() {
    let adapter = ScriptedProbe::all_native();
    adapter.set_error(
        ProbeMode::Steering,
        signal_error(
            ErrorCode::LimitExceeded,
            "onboarding bound exhausted",
            "onboarding_bound_exhausted",
        ),
    );
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(levels_of(&matrix), vec![MatrixLevel::Unverified; 7]);
    assert_eq!(
        reason_of(&matrix, &ProbeMode::Steering),
        Some("onboarding bound exhausted".to_string())
    );
    assert_eq!(
        reason_of(&matrix, &ProbeMode::OneShot),
        Some("onboarding_bound_exhausted".to_string())
    );
    assert_eq!(adapter.calls.borrow().clone(), vec!["steering".to_string()]);
}

#[test]
fn f5_runtime_caps_split_table() {
    struct Case {
        name: &'static str,
        input: &'static str,
        platform: &'static str,
        expected: &'static [&'static str],
    }
    const CASES: &[Case] = &[
        Case {
            name: "f5_runtime_caps_windows_override",
            input: ";a;b;",
            platform: "windows",
            expected: &["a", "b"],
        },
        Case {
            name: "f5_runtime_caps_unix_override",
            input: "a:b",
            platform: "unix",
            expected: &["a", "b"],
        },
        Case {
            name: "f5_runtime_caps_override_blank",
            input: "a;;b",
            platform: "windows",
            expected: &["a", "b"],
        },
        Case {
            name: "split_non_ascii_preserved",
            input: "技能:工作",
            platform: "unix",
            expected: &["技能", "工作"],
        },
        Case {
            name: "split_keeps_duplicates",
            input: "a:a",
            platform: "unix",
            expected: &["a", "a"],
        },
    ];
    for case in CASES {
        let _case_name = crate::CaseName(case.name);
        let expected: Vec<String> = case.expected.iter().map(|s| s.to_string()).collect();
        assert_eq!(
            split_skills_dir_list(case.input, case.platform),
            expected,
            "case {}",
            case.name
        );
    }
}

#[test]
fn f5_runtime_caps_folders() {
    let adapter = ScriptedProbe::all_native();
    adapter.set_folders(vec![
        ScriptedProbe::test_folder("/home/user/.codex/skills", "detected", true),
        ScriptedProbe::test_folder(
            "/home/user/.claude/skills",
            "external-operator-not-worker",
            false,
        ),
    ]);
    let context = test_context();
    let found = discover_folders(&adapter, &context, None).expect("discovery succeeds");
    assert_eq!(
        found
            .iter()
            .map(|folder| folder.path.clone())
            .collect::<Vec<_>>(),
        vec![
            "/home/user/.codex/skills".to_string(),
            "/home/user/.claude/skills".to_string()
        ]
    );
}

#[test]
fn t05_runtime_caps_active_steer() {
    let adapter = ScriptedProbe::all_native();
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(
        level_of(&matrix, &ProbeMode::Steering),
        Some(MatrixLevel::Native)
    );
    assert_eq!(
        matrix
            .modes
            .iter()
            .find(|record| record.mode == ProbeMode::Steering)
            .map(|record| record.evidence_refs.clone()),
        Some(vec!["S13A-STEER:U".to_string()])
    );
    assert_eq!(matrix.context, test_context());
    assert_eq!(matrix.generation, 0);
    assert_eq!(matrix.modes.len(), 7);
}

#[test]
fn t05_runtime_caps_resume() {
    let adapter = ScriptedProbe::all_native();
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(
        level_of(&matrix, &ProbeMode::Resume),
        Some(MatrixLevel::Native)
    );
    assert_eq!(
        matrix
            .modes
            .iter()
            .find(|record| record.mode == ProbeMode::Resume)
            .map(|record| record.evidence_refs.clone()),
        Some(vec![
            "session-continuity:sess-1".to_string(),
            "no-handshake".to_string()
        ])
    );
}

#[test]
fn t05_runtime_caps_omitted_load() {
    let adapter = ScriptedProbe::all_native();
    adapter.set_level(ProbeMode::Resume, MatrixLevel::Absent);
    adapter.set_reason(
        ProbeMode::Resume,
        "route not negotiated: loadSession omitted",
    );
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(
        level_of(&matrix, &ProbeMode::Resume),
        Some(MatrixLevel::Absent)
    );
    assert_eq!(
        reason_of(&matrix, &ProbeMode::Resume),
        Some("route not negotiated: loadSession omitted".to_string())
    );
    assert_eq!(
        level_of(&matrix, &ProbeMode::Steering),
        Some(MatrixLevel::Native)
    );
}

#[test]
fn t05_runtime_caps_invalid_protocol() {
    let adapter = ScriptedProbe::all_native();
    for mode in [
        ProbeMode::Steering,
        ProbeMode::OneShot,
        ProbeMode::Persistent,
        ProbeMode::Resume,
        ProbeMode::ModelListing,
        ProbeMode::UsageReading,
        ProbeMode::SkillFolders,
    ] {
        adapter.set_error(
            mode,
            signal_error(
                ErrorCode::Unsupported,
                "unsupported_protocol_version: connection closed",
                "unsupported_protocol_version",
            ),
        );
    }
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(levels_of(&matrix), vec![MatrixLevel::Unverified; 7]);
    assert_eq!(
        reason_of(&matrix, &ProbeMode::Steering),
        Some("unsupported_protocol_version: connection closed".to_string())
    );
    assert_eq!(adapter.sessions_created.get(), 0);
    assert!(adapter.closed.get());
    assert_eq!(adapter.calls.borrow().clone(), vec!["steering".to_string()]);
}

#[test]
fn t05_runtime_caps_not_active() {
    let adapter = ScriptedProbe::all_native();
    adapter.set_error(
        ProbeMode::Steering,
        scripted_error(
            ErrorCode::InvalidInput,
            "NOT_ACTIVE: fixture lacks active turn",
        ),
    );
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(
        level_of(&matrix, &ProbeMode::Steering),
        Some(MatrixLevel::Unverified)
    );
    assert_ne!(
        level_of(&matrix, &ProbeMode::Steering),
        Some(MatrixLevel::Absent)
    );
    assert_eq!(
        reason_of(&matrix, &ProbeMode::Steering),
        Some("NOT_ACTIVE: fixture lacks active turn".to_string())
    );
    assert_eq!(
        level_of(&matrix, &ProbeMode::OneShot),
        Some(MatrixLevel::Native)
    );
}

#[test]
fn t05_runtime_caps_probe_order() {
    let adapter = ScriptedProbe::all_native();
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(
        adapter.calls.borrow().clone(),
        vec![
            "steering".to_string(),
            "one-shot".to_string(),
            "persistent".to_string(),
            "resume".to_string(),
            "model-listing".to_string(),
            "usage-reading".to_string(),
            "skill-folders".to_string(),
        ]
    );
    assert_eq!(matrix.modes.len(), 7);
}

#[test]
fn t05_runtime_caps_windows_paths() {
    let adapter = ScriptedProbe::all_native();
    let mut context = test_context();
    context.os = "windows".to_string();
    let found = discover_folders(&adapter, &context, Some("C:\\工作 空間\\skills;D:\\技能"))
        .expect("discovery succeeds");
    assert_eq!(
        found
            .iter()
            .map(|folder| folder.path.clone())
            .collect::<Vec<_>>(),
        vec!["C:\\工作 空間\\skills".to_string(), "D:\\技能".to_string()]
    );
}

#[test]
fn t05_runtime_caps_timeout() {
    let adapter = ScriptedProbe::all_native();
    adapter.set_error(
        ProbeMode::OneShot,
        scripted_error(ErrorCode::IoError, "mode timed out after 60s"),
    );
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(
        level_of(&matrix, &ProbeMode::OneShot),
        Some(MatrixLevel::Unverified)
    );
    assert_eq!(
        reason_of(&matrix, &ProbeMode::OneShot),
        Some("mode timed out after 60s".to_string())
    );
    assert_eq!(
        level_of(&matrix, &ProbeMode::Steering),
        Some(MatrixLevel::Native)
    );
    assert_eq!(
        level_of(&matrix, &ProbeMode::Persistent),
        Some(MatrixLevel::Native)
    );
    assert_eq!(adapter.calls.borrow().len(), 7);
    assert_eq!(adapter.deadlines.borrow().clone(), vec![60; 7]);
}

#[test]
fn t05_runtime_caps_version_invalidation() {
    let adapter = ScriptedProbe::all_native();
    let old_context = test_context();
    let probed = probe(&old_context, &adapter).expect("probe succeeds");
    assert_eq!(
        level_of(&probed, &ProbeMode::Steering),
        Some(MatrixLevel::Native)
    );
    let mut new_context = old_context.clone();
    new_context.version_hash = "vhash-2".to_string();
    let invalidated = invalidate_on_change(&probed, &new_context);
    assert_eq!(invalidated.context, new_context);
    assert_eq!(invalidated.generation, 1);
    assert_eq!(levels_of(&invalidated), vec![MatrixLevel::Unverified; 7]);
    assert_eq!(
        reason_of(&invalidated, &ProbeMode::Steering),
        Some("context_changed:version_hash".to_string())
    );
    let stable = invalidate_on_change(&invalidated, &new_context);
    assert_eq!(stable, invalidated);
    let stale = invalidate_on_change(&invalidated, &old_context);
    assert_eq!(stale.generation, 2);
    assert_eq!(levels_of(&stale), vec![MatrixLevel::Unverified; 7]);
}

#[test]
fn t05_runtime_caps_transport_context() {
    let adapter = ScriptedProbe::all_native();
    adapter
        .steering_by_mode
        .borrow_mut()
        .insert("exec".to_string(), MatrixLevel::Native);
    adapter
        .steering_by_mode
        .borrow_mut()
        .insert("serve".to_string(), MatrixLevel::Partial);
    let mut exec_context = test_context();
    exec_context.mode = "exec".to_string();
    let mut serve_context = test_context();
    serve_context.mode = "serve".to_string();
    let exec_matrix = probe(&exec_context, &adapter).expect("probe succeeds");
    let serve_matrix = probe(&serve_context, &adapter).expect("probe succeeds");
    assert_eq!(
        level_of(&exec_matrix, &ProbeMode::Steering),
        Some(MatrixLevel::Native)
    );
    assert_eq!(
        level_of(&serve_matrix, &ProbeMode::Steering),
        Some(MatrixLevel::Partial)
    );
    assert_eq!(exec_matrix.context.mode, "exec".to_string());
    assert_eq!(serve_matrix.context.mode, "serve".to_string());
}

#[test]
fn t05_runtime_caps_usage_empty() {
    let adapter = ScriptedProbe::all_native();
    adapter.set_error(
        ProbeMode::UsageReading,
        scripted_error(ErrorCode::InvalidInput, "usage_empty: no data"),
    );
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(
        level_of(&matrix, &ProbeMode::UsageReading),
        Some(MatrixLevel::Unverified)
    );
    assert_eq!(
        reason_of(&matrix, &ProbeMode::UsageReading),
        Some("usage_empty: no data".to_string())
    );
}

#[test]
fn t05_runtime_caps_usage_invalid() {
    let adapter = ScriptedProbe::all_native();
    adapter.set_error(
        ProbeMode::UsageReading,
        scripted_error(
            ErrorCode::InvalidInput,
            "usage_parse_error: percentage missing",
        ),
    );
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(
        level_of(&matrix, &ProbeMode::UsageReading),
        Some(MatrixLevel::Unverified)
    );
    assert_eq!(
        reason_of(&matrix, &ProbeMode::UsageReading),
        Some("usage_parse_error: percentage missing".to_string())
    );
}

#[test]
fn t05_runtime_caps_usage_disabled() {
    let adapter = ScriptedProbe::all_native();
    adapter.set_error(
        ProbeMode::UsageReading,
        scripted_error(ErrorCode::Forbidden, "contract_unverified: source disabled"),
    );
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(
        level_of(&matrix, &ProbeMode::UsageReading),
        Some(MatrixLevel::Unverified)
    );
    assert_eq!(
        reason_of(&matrix, &ProbeMode::UsageReading),
        Some("contract_unverified: source disabled".to_string())
    );
}

#[test]
fn t05_runtime_caps_usage_login_mismatch() {
    let adapter = ScriptedProbe::all_native();
    adapter.set_error(
        ProbeMode::UsageReading,
        scripted_error(
            ErrorCode::Forbidden,
            "login_mismatch: selected login differs",
        ),
    );
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(
        level_of(&matrix, &ProbeMode::UsageReading),
        Some(MatrixLevel::Unverified)
    );
    assert_eq!(
        reason_of(&matrix, &ProbeMode::UsageReading),
        Some("login_mismatch: selected login differs".to_string())
    );
}

#[test]
fn t05_runtime_caps_usage_verified() {
    let adapter = ScriptedProbe::all_native();
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    let usage = matrix
        .modes
        .iter()
        .find(|record| record.mode == ProbeMode::UsageReading)
        .expect("usage mode present");
    assert_eq!(usage.level, MatrixLevel::Native);
    assert_eq!(
        usage.evidence_refs,
        vec!["used_percent:62".to_string(), "tokens:123".to_string()]
    );
    assert_eq!(
        usage.sources,
        vec!["source:login-alice".to_string(), "login:alice".to_string()]
    );
}

#[test]
fn f5_runtime_caps_absent_does_not_disable() {
    let adapter = ScriptedProbe::all_native();
    adapter.set_level(ProbeMode::Resume, MatrixLevel::Absent);
    adapter.set_reason(ProbeMode::Resume, "route not negotiated");
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(
        level_of(&matrix, &ProbeMode::Resume),
        Some(MatrixLevel::Absent)
    );
    assert_eq!(
        level_of(&matrix, &ProbeMode::Steering),
        Some(MatrixLevel::Native)
    );
}

#[test]
fn t05_runtime_caps_cleanup() {
    let adapter = ScriptedProbe::all_native();
    adapter.track_children.set(true);
    adapter.set_error(
        ProbeMode::Persistent,
        scripted_error(ErrorCode::IoError, "mode timed out after 60s"),
    );
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(
        level_of(&matrix, &ProbeMode::Persistent),
        Some(MatrixLevel::Unverified)
    );
    assert_eq!(
        level_of(&matrix, &ProbeMode::Steering),
        Some(MatrixLevel::Native)
    );
    assert_eq!(
        level_of(&matrix, &ProbeMode::Resume),
        Some(MatrixLevel::Native)
    );
    assert_eq!(adapter.calls.borrow().len(), 7);
    assert_eq!(adapter.spawned_children.get(), 7);
    assert_eq!(adapter.deadlines.borrow().clone(), vec![60; 7]);
}

#[test]
fn probe_empty_text_preserved() {
    let adapter = ScriptedProbe::all_native();
    let mut context = test_context();
    context.runtime = String::new();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(matrix.context.runtime, String::new());
}

#[test]
fn probe_whitespace_text_preserved() {
    let adapter = ScriptedProbe::all_native();
    let mut context = test_context();
    context.runtime = "   ".to_string();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(matrix.context.runtime, "   ".to_string());
}

#[test]
fn probe_absent_options_preserved() {
    let adapter = ScriptedProbe::all_native();
    let mut context = test_context();
    context.protocol_version = None;
    context.model = None;
    context.effort = None;
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(matrix.context.protocol_version, None);
    assert_eq!(matrix.context.model, None);
    assert_eq!(matrix.context.effort, None);
}

#[test]
fn probe_non_ascii_text_preserved() {
    let adapter = ScriptedProbe::all_native();
    let mut context = test_context();
    context.runtime = "工作空間".to_string();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(matrix.context.runtime, "工作空間".to_string());
}

#[test]
fn probe_attempts_all_modes() {
    let adapter = ScriptedProbe::all_native();
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(adapter.calls.borrow().len(), 7);
    assert_eq!(matrix.modes.len(), 7);
    assert_eq!(adapter.deadlines.borrow().clone(), vec![60; 7]);
}

#[test]
fn probe_failing_adapter_yields_unverified() {
    let adapter = ScriptedProbe::all_native();
    for mode in [
        ProbeMode::Steering,
        ProbeMode::OneShot,
        ProbeMode::Persistent,
        ProbeMode::Resume,
        ProbeMode::ModelListing,
        ProbeMode::UsageReading,
        ProbeMode::SkillFolders,
    ] {
        adapter.set_error(mode, scripted_error(ErrorCode::IoError, "probe failed"));
    }
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(levels_of(&matrix), vec![MatrixLevel::Unverified; 7]);
    assert_eq!(
        reason_of(&matrix, &ProbeMode::Steering),
        Some("probe failed".to_string())
    );
}

#[test]
fn fresh_record_is_fresh() {
    let record = ModeRecord {
        mode: ProbeMode::Steering,
        sources: vec!["fixture".to_string()],
        evidence_refs: vec!["S13A-STEER:U".to_string()],
        reason: None,
        tested_at: base_time(),
        expires_at: fresh_expires(),
        level: MatrixLevel::Native,
    };
    assert!(is_fresh(&record, base_time()));
}

#[test]
fn fresh_record_expired_after_ttl() {
    let record = ModeRecord {
        mode: ProbeMode::Steering,
        sources: vec!["fixture".to_string()],
        evidence_refs: Vec::new(),
        reason: None,
        tested_at: base_time(),
        expires_at: fresh_expires(),
        level: MatrixLevel::Native,
    };
    assert!(!is_fresh(&record, fresh_expires() + Duration::from_secs(1)));
}

#[test]
fn fresh_record_at_expiry() {
    let record = ModeRecord {
        mode: ProbeMode::Steering,
        sources: vec!["fixture".to_string()],
        evidence_refs: Vec::new(),
        reason: None,
        tested_at: base_time(),
        expires_at: fresh_expires(),
        level: MatrixLevel::Native,
    };
    assert!(!is_fresh(&record, fresh_expires()));
}

#[test]
fn fresh_record_before_expiry() {
    let record = ModeRecord {
        mode: ProbeMode::Steering,
        sources: vec!["fixture".to_string()],
        evidence_refs: Vec::new(),
        reason: None,
        tested_at: base_time(),
        expires_at: fresh_expires(),
        level: MatrixLevel::Native,
    };
    assert!(is_fresh(&record, fresh_expires() - Duration::from_secs(1)));
}

#[test]
fn fresh_epoch_now_counts() {
    let record = ModeRecord {
        mode: ProbeMode::Steering,
        sources: vec!["fixture".to_string()],
        evidence_refs: Vec::new(),
        reason: None,
        tested_at: base_time(),
        expires_at: fresh_expires(),
        level: MatrixLevel::Native,
    };
    assert!(is_fresh(&record, SystemTime::UNIX_EPOCH));
}

#[test]
fn fresh_ignores_text_and_sources() {
    let empty = ModeRecord {
        mode: ProbeMode::Steering,
        sources: Vec::new(),
        evidence_refs: Vec::new(),
        reason: Some(String::new()),
        tested_at: base_time(),
        expires_at: fresh_expires(),
        level: MatrixLevel::Native,
    };
    assert!(is_fresh(&empty, base_time()));
    let blank = ModeRecord {
        reason: Some("   ".to_string()),
        sources: vec!["x".to_string(), "x".to_string()],
        ..empty.clone()
    };
    assert!(is_fresh(&blank, base_time()));
    let no_reason = ModeRecord {
        reason: None,
        ..empty.clone()
    };
    assert!(is_fresh(&no_reason, base_time()));
}

#[test]
fn invalidate_same_context_unchanged() {
    let adapter = ScriptedProbe::all_native();
    let mut context = test_context();
    context.runtime = String::new();
    context.protocol_version = None;
    context.model = None;
    context.effort = None;
    let probed = probe(&context, &adapter).expect("probe succeeds");
    let kept = invalidate_on_change(&probed, &context);
    assert_eq!(kept, probed);
    assert_eq!(kept.generation, 0);
}

#[test]
fn invalidate_changed_context_marks_unverified() {
    let adapter = ScriptedProbe::all_native();
    let old_context = test_context();
    let probed = probe(&old_context, &adapter).expect("probe succeeds");
    let mut new_context = old_context.clone();
    new_context.runtime = "   ".to_string();
    new_context.model = Some("模型".to_string());
    let invalidated = invalidate_on_change(&probed, &new_context);
    assert_eq!(invalidated.generation, 1);
    assert_eq!(levels_of(&invalidated), vec![MatrixLevel::Unverified; 7]);
    assert_eq!(
        reason_of(&invalidated, &ProbeMode::Steering),
        Some("context_changed:runtime,model".to_string())
    );
}

#[test]
fn invalidate_preserves_duplicate_modes() {
    let record = ModeRecord {
        mode: ProbeMode::Steering,
        sources: vec!["fixture".to_string()],
        evidence_refs: vec!["S13A-STEER:U".to_string()],
        reason: None,
        tested_at: base_time(),
        expires_at: fresh_expires(),
        level: MatrixLevel::Native,
    };
    let probed = MatrixRecord {
        context: test_context(),
        modes: vec![record.clone(), record],
        generation: 0,
    };
    let mut new_context = test_context();
    new_context.version_hash = "vhash-2".to_string();
    let invalidated = invalidate_on_change(&probed, &new_context);
    assert_eq!(invalidated.modes.len(), 2);
    assert_eq!(levels_of(&invalidated), vec![MatrixLevel::Unverified; 2]);
}

#[test]
fn split_empty_value_returns_empty() {
    assert_eq!(split_skills_dir_list("", "windows"), Vec::<String>::new());
}

#[test]
fn split_whitespace_value_returns_empty() {
    assert_eq!(
        split_skills_dir_list("  ;  ", "windows"),
        Vec::<String>::new()
    );
}

#[test]
fn split_platform_separator() {
    assert_eq!(
        split_skills_dir_list("a;b", "windows"),
        vec!["a".to_string(), "b".to_string()]
    );
    assert_eq!(
        split_skills_dir_list("a;b", "win32"),
        vec!["a".to_string(), "b".to_string()]
    );
    assert_eq!(
        split_skills_dir_list("a:b", "linux"),
        vec!["a".to_string(), "b".to_string()]
    );
    assert_eq!(split_skills_dir_list("a;b", ""), vec!["a;b".to_string()]);
    assert_eq!(
        split_skills_dir_list("a:b", " "),
        vec!["a".to_string(), "b".to_string()]
    );
    assert_eq!(
        split_skills_dir_list("a:b", "視窗"),
        vec!["a".to_string(), "b".to_string()]
    );
}

#[test]
fn discover_returns_detected() {
    let adapter = ScriptedProbe::all_native();
    let expected = vec![ScriptedProbe::test_folder(
        "/home/user/.codex/skills",
        "detected",
        true,
    )];
    adapter.set_folders(expected.clone());
    let context = test_context();
    let found = discover_folders(&adapter, &context, None).expect("discovery succeeds");
    assert_eq!(found, expected);
}

#[test]
fn discover_adapter_error_propagates() {
    let adapter = ScriptedProbe::all_native();
    let expected = scripted_error(ErrorCode::IoError, "folder enumeration failed");
    *adapter.folders_error.borrow_mut() = Some(expected.clone());
    let context = test_context();
    assert_eq!(discover_folders(&adapter, &context, None), Err(expected));
}

#[test]
fn discover_empty_override_ignored() {
    let adapter = ScriptedProbe::all_native();
    adapter.set_folders(vec![ScriptedProbe::test_folder(
        "/home/user/.codex/skills",
        "detected",
        true,
    )]);
    let context = test_context();
    let found = discover_folders(&adapter, &context, Some("")).expect("discovery succeeds");
    assert_eq!(
        found
            .iter()
            .map(|folder| folder.path.clone())
            .collect::<Vec<_>>(),
        vec!["/home/user/.codex/skills".to_string()]
    );
    let blank = discover_folders(&adapter, &context, Some("  :  ")).expect("discovery succeeds");
    assert_eq!(
        blank
            .iter()
            .map(|folder| folder.path.clone())
            .collect::<Vec<_>>(),
        vec!["/home/user/.codex/skills".to_string()]
    );
    let named = discover_folders(&adapter, &context, Some("技能")).expect("discovery succeeds");
    assert_eq!(
        named
            .iter()
            .map(|folder| folder.path.clone())
            .collect::<Vec<_>>(),
        vec!["技能".to_string(), "/home/user/.codex/skills".to_string()]
    );
}

#[test]
fn discover_separator_edge_cases() {
    let adapter = ScriptedProbe::all_native();
    let mut empty_os = test_context();
    empty_os.os = String::new();
    empty_os.protocol_version = None;
    empty_os.model = None;
    empty_os.effort = None;
    let found = discover_folders(&adapter, &empty_os, Some("a:b")).expect("discovery succeeds");
    assert_eq!(
        found
            .iter()
            .map(|folder| folder.path.clone())
            .collect::<Vec<_>>(),
        vec!["a".to_string(), "b".to_string()]
    );
    let mut other_os = test_context();
    other_os.os = "工作".to_string();
    let kept = discover_folders(&adapter, &other_os, Some("a:b")).expect("discovery succeeds");
    assert_eq!(
        kept.iter()
            .map(|folder| folder.path.clone())
            .collect::<Vec<_>>(),
        vec!["a".to_string(), "b".to_string()]
    );
    let mut blank_os = test_context();
    blank_os.os = " ".to_string();
    let spaced = discover_folders(&adapter, &blank_os, Some("a:b")).expect("discovery succeeds");
    assert_eq!(spaced.len(), 2);
}

#[test]
fn probe_unsupported_mode_does_not_stop_others() {
    let adapter = ScriptedProbe::all_native();
    adapter.set_error(
        ProbeMode::Resume,
        scripted_error(ErrorCode::Unsupported, "resume route unsupported"),
    );
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(adapter.calls.borrow().len(), 7);
    assert_eq!(
        level_of(&matrix, &ProbeMode::Resume),
        Some(MatrixLevel::Unverified)
    );
    assert_eq!(
        level_of(&matrix, &ProbeMode::ModelListing),
        Some(MatrixLevel::Native)
    );
}

#[test]
fn probe_limit_error_is_per_mode_timeout() {
    let adapter = ScriptedProbe::all_native();
    adapter.set_error(
        ProbeMode::OneShot,
        scripted_error(ErrorCode::LimitExceeded, "mode timed out after 60s"),
    );
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert_eq!(adapter.calls.borrow().len(), 7);
    assert_eq!(
        level_of(&matrix, &ProbeMode::OneShot),
        Some(MatrixLevel::Unverified)
    );
    assert_eq!(
        level_of(&matrix, &ProbeMode::Persistent),
        Some(MatrixLevel::Native)
    );
}

#[test]
fn probe_expiry_clamped() {
    let adapter = ScriptedProbe::all_native();
    adapter
        .expires_override
        .set(Some(base_time() + Duration::from_secs(400 * 86400)));
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert!(
        matrix
            .modes
            .iter()
            .all(|record| record.expires_at == base_time() + Duration::from_secs(30 * 86400))
    );
}

#[test]
fn probe_expiry_within_ceiling_kept() {
    let adapter = ScriptedProbe::all_native();
    let context = test_context();
    let matrix = probe(&context, &adapter).expect("probe succeeds");
    assert!(
        matrix
            .modes
            .iter()
            .all(|record| record.expires_at == fresh_expires())
    );
}

#[test]
fn fresh_ignores_non_ascii_text() {
    let record = ModeRecord {
        mode: ProbeMode::Steering,
        sources: vec!["來源".to_string()],
        evidence_refs: Vec::new(),
        reason: Some("原因".to_string()),
        tested_at: base_time(),
        expires_at: fresh_expires(),
        level: MatrixLevel::Native,
    };
    assert!(is_fresh(&record, base_time()));
}
