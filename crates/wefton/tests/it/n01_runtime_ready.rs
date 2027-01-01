#![cfg(unix)]
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::proto_vocab::PluginState;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_host_state::fs_boundary::{HostFilesystemAdapter, host_filesystem_adapter};
use wefton_plugins::registry::n01_registry_file;
use wefton_plugins::registry::n01_runtime_ready::{ReadyRuntime, mark_ready};

fn fixture() -> (tempfile::TempDir, HostFilesystemAdapter) {
    let dir = tempfile::tempdir().unwrap();
    let fs = host_filesystem_adapter(dir.path()).unwrap();
    (dir, fs)
}
fn manifest(id: &str) -> JsonValue {
    wefton_plugin_rules::manifest::parse_manifest_text(
        &format!(
            r#"{{"apiVersion":"wefton.dev/v1alpha1","kind":"AgentRuntimePlugin","metadata":{{"id":"{id}"}},"spec":{{"transport":{{"driver":"native-rpc"}}}}}}"#
        ),
        wefton_plugin_rules::manifest::ManifestFormat::Json,
    )
    .unwrap()
}
fn ready<'a>(id: &'a str, manifest: &'a JsonValue, actor: &'a str) -> ReadyRuntime<'a> {
    ReadyRuntime {
        id,
        plugin_version: "0.163.0",
        binary_path: "/opt/codex/bin/codex",
        digest: "abc123",
        manifest,
        actor,
        tested_at: UNIX_EPOCH + Duration::from_secs(1_700_000_000),
        data_dir_identity: "",
        schema_hash: None,
        source_path: None,
        outside_sandbox: true,
    }
}
fn seed(dir: &Path, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir.join("runtimes")).unwrap();
    std::fs::set_permissions(dir.join("runtimes"), std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(dir.join("runtimes/registry.json"), text).unwrap();
}
fn field_of<'a>(value: Option<&'a JsonValue>, key: &str) -> Option<&'a JsonValue> {
    match value {
        Some(JsonValue::Object(fields)) => fields.get(key),
        _ => None,
    }
}
fn ids(fs: &HostFilesystemAdapter) -> Vec<(String, PluginState)> {
    n01_registry_file::inventory(fs)
        .unwrap()
        .into_iter()
        .map(|entry| (entry.id, entry.state))
        .collect()
}

#[test]
fn ready_creates_runtimes_dir_and_inventory_reads_ready() {
    let (dir, fs) = fixture();
    assert!(!dir.path().join("runtimes").exists());
    let m = manifest("openai.codex");
    mark_ready(&fs, &ready("openai.codex", &m, "human:alice")).unwrap();
    let inventory = n01_registry_file::inventory(&fs).unwrap();
    assert_eq!(inventory.len(), 1);
    let entry = &inventory[0];
    assert_eq!(entry.id, "openai.codex");
    assert_eq!(entry.state, PluginState::Ready);
    assert_eq!(entry.path.as_deref(), Some("/opt/codex/bin/codex"));
    assert_eq!(entry.plugin_version, "0.163.0");
    assert_eq!(entry.digest, "abc123");
    assert!(!entry.serve && !entry.fixture);
    let JsonValue::Object(fields) = &entry.manifest else {
        panic!("manifest object")
    };
    assert_eq!(
        fields.get("kind"),
        Some(&JsonValue::String("AgentRuntimePlugin".into()))
    );
    assert!(!entry.id.starts_with("api."));
    let api_route = field_of(fields.get("metadata"), "api_route");
    assert_ne!(api_route, Some(&JsonValue::Bool(true)));
    assert_eq!(
        fields.get("approved_by"),
        Some(&JsonValue::String("human:alice".into()))
    );
    assert_eq!(entry.report_status.as_deref(), Some("UNVERIFIED"));
}

#[test]
fn ready_creates_runtimes_dir_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, fs) = fixture();
    let m = manifest("openai.codex");
    mark_ready(&fs, &ready("openai.codex", &m, "human:alice")).unwrap();
    let mode = std::fs::metadata(dir.path().join("runtimes"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700, "runtimes/ must be owner-only");
}

#[test]
fn ready_tightens_existing_loose_runtimes_dir() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, fs) = fixture();
    seed(dir.path(), r#"{"version":1,"runtimes":[]}"#);
    let runtimes = dir.path().join("runtimes");
    std::fs::set_permissions(&runtimes, std::fs::Permissions::from_mode(0o777)).unwrap();
    let m = manifest("openai.codex");
    mark_ready(&fs, &ready("openai.codex", &m, "human:alice")).unwrap();
    let mode = std::fs::metadata(&runtimes).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700, "a loose runtimes/ must be tightened");
    assert_eq!(n01_registry_file::inventory(&fs).unwrap().len(), 1);
}

#[test]
fn ready_upserts_and_keeps_other_entries() {
    let (dir, fs) = fixture();
    seed(
        dir.path(),
        r#"{"version":1,"runtimes":[{"id":"other.rt","state":"INSTALLED","kind":"AgentRuntimePlugin"}]}"#,
    );
    let m = manifest("openai.codex");
    mark_ready(&fs, &ready("openai.codex", &m, "human:alice")).unwrap();
    mark_ready(&fs, &ready("openai.codex", &m, "human:bob")).unwrap();
    assert_eq!(
        ids(&fs),
        vec![
            ("other.rt".to_string(), PluginState::Installed),
            ("openai.codex".to_string(), PluginState::Ready)
        ]
    );
    let text = std::fs::read_to_string(dir.path().join("runtimes/registry.json")).unwrap();
    assert!(text.contains("human:bob") && !text.contains("human:alice"));
    assert_eq!(text.matches("openai.codex\"").count(), 2);
}

#[test]
fn ready_refuses_non_human_actor_and_empty_fields() {
    let (dir, fs) = fixture();
    let m = manifest("openai.codex");
    for actor in ["agent:x", "human:", "human:  ", ""] {
        let err = mark_ready(&fs, &ready("openai.codex", &m, actor)).unwrap_err();
        assert_eq!(err.code, ErrorCode::ApprovalRequired);
    }
    let mut empties = Vec::new();
    for field in 0..4 {
        let mut runtime = ready("openai.codex", &m, "human:alice");
        match field {
            0 => runtime.id = "",
            1 => runtime.plugin_version = " ",
            2 => runtime.binary_path = "",
            _ => runtime.digest = "",
        }
        empties.push(mark_ready(&fs, &runtime).unwrap_err().code);
    }
    assert!(empties.iter().all(|code| *code == ErrorCode::InvalidInput));
    let not_runtime = wefton_plugin_rules::manifest::parse_manifest_text(
        r#"{"kind":"Other","metadata":{"id":"openai.codex"}}"#,
        wefton_plugin_rules::manifest::ManifestFormat::Json,
    )
    .unwrap();
    let err = mark_ready(&fs, &ready("openai.codex", &not_runtime, "human:alice")).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(!dir.path().join("runtimes").exists());
    assert!(!dir.path().join("runtimes/registry.json").exists());
}

#[test]
fn ready_refuses_manifest_id_mismatch() {
    let (dir, fs) = fixture();
    let m = manifest("someone.else");
    let err = mark_ready(&fs, &ready("openai.codex", &m, "human:alice")).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(!dir.path().join("runtimes").exists());
}

#[test]
fn ready_refuses_disabled_existing_entry() {
    let (dir, fs) = fixture();
    let original = r#"{"version":1,"runtimes":[{"id":"openai.codex","state":"DISABLED","kind":"AgentRuntimePlugin"}]}"#;
    seed(dir.path(), original);
    let m = manifest("openai.codex");
    let err = mark_ready(&fs, &ready("openai.codex", &m, "human:alice")).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidTransition);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("runtimes/registry.json")).unwrap(),
        original
    );
    assert_eq!(
        ids(&fs),
        vec![("openai.codex".to_string(), PluginState::Disabled)]
    );
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_pisetup_status_walks_to_guide_and_survives_update() {
    use wefton_host_state::signin_store::{ApiKeyringOperation, api_keyring_operation};
    use wefton_state_ports::store::{InsertRecord, StorePort};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store};

    let (dir, fs) = fixture();
    let data = dir.path();
    let _keys = crate::harness::keyring_guard::TestKeys::of(data);
    let store = |path: &Path| {
        open_file_store(FileStoreOptions {
            dir: path.to_owned(),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 1024 * 1024,
        })
    };
    let id = "project_7123456789abcdef0123456789abcdef";
    let project = data.join("projects").join(id);
    std::fs::create_dir_all(&project).unwrap();
    store(data)
        .insert(
            "projects",
            &InsertRecord {
                id: id.into(),
                fields: [
                    ("name".into(), JsonValue::String("p1".into())),
                    (
                        "createdAt".into(),
                        JsonValue::String("2026-01-01T00:00:00.000Z".into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    std::fs::write(data.join("sandbox.json"), "{}").unwrap();
    let answer = |choice: &str| {
        let context = serde_json::json!({"answers": {
            "runtime":"pi.pi", "loginRuntimes":["pi.pi"], "environmentReady":true,
            "allowApiKeyModels": choice
        }});
        std::fs::write(data.join("context.json"), context.to_string()).unwrap();
    };
    let next = |command: &str, ready: bool| {
        let out = crate::harness::ext::run_wefton(data, &["status", "--json"]);
        assert!(out.status.success(), "{}", out.stderr_str());
        let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let line = value["next"].as_str().unwrap_or_default();
        assert!(
            line.starts_with(command) && line.contains(data.to_str().unwrap()),
            "{value}"
        );
        assert_eq!(value["ready"], ready, "{value}");
    };
    let fetch = |version: &str| {
        let folder = data.join(format!(
            "runtimes/fetched/pi.pi/{version}-linux-{}",
            std::env::consts::ARCH
        ));
        std::fs::create_dir_all(folder.join("pi")).unwrap();
        let path = folder.join("pi/pi");
        wefton_testkit::exec_fixture::write_executable(&path, b"#!/bin/sh\nexit 0\n", 0o755)
            .unwrap();
        let receipt =
            serde_json::json!({"runtime_id":"pi.pi","version":version,"executable":"pi/pi"});
        std::fs::write(folder.join("fetch-receipt.json"), receipt.to_string()).unwrap();
        path
    };
    let admit = |path: &Path, version: &str| {
        let m = manifest("pi.pi");
        let mut row = ready("pi.pi", &m, "human:alice");
        row.plugin_version = version;
        row.binary_path = path.to_str().unwrap();
        mark_ready(&fs, &row).unwrap();
    };
    answer("off");
    next("wefton setup fetch --runtime pi.pi", false);
    let old = fetch("1.10.0");
    let context = data.join("context.json");
    std::fs::remove_file(&context).unwrap();
    next("wefton setup --runtime pi.pi", false);
    std::fs::write(&context, r#"{"answers":{"runtime":"grok"}}"#).unwrap();
    next("wefton setup fetch --runtime xai.grok", false);
    answer("off");
    seed(
        data,
        r#"{"version":1,"runtimes":[{"id":"pi.pi","state":"DISABLED","kind":"AgentRuntimePlugin"}]}"#,
    );
    let out = crate::harness::ext::run_wefton(data, &["status", "--json"]);
    assert!(out.status.success(), "{}", out.stderr_str());
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        !value["next"].as_str().unwrap().contains("pi.pi"),
        "{value}"
    );
    n01_registry_file::replace_registry(&fs, &[]).unwrap();
    next("wefton setup --runtime pi.pi", false);
    admit(&old, "1.10.0");
    next("wefton setup --runtime pi.pi", false);
    answer("on");
    next("wefton api-route set", false);
    let route = |name: &str| {
        store(data)
            .insert(
                "api-routes",
                &InsertRecord {
                    id: name.into(),
                    fields: [
                        ("model".into(), JsonValue::String("m".into())),
                        (
                            "baseUrl".into(),
                            JsonValue::String("http://127.0.0.1:9/v1/".into()),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
    };
    route("local");
    next("wefton api-route set", false);
    if crate::harness::keyring_skip::skip_without_keyring() {
        return;
    }
    let key = |name: &str| {
        assert!(
            api_keyring_operation(
                data,
                &format!("api-route.{name}"),
                ApiKeyringOperation::Paste(b"made-up-test-key-012345")
            )
            .unwrap()
        );
    };
    key("local");
    next("wefton guide", false);
    let entries = n01_registry_file::snapshot_entries(&fs).unwrap();
    n01_registry_file::replace_registry(&fs, &[]).unwrap();
    next("wefton setup --runtime pi.pi", false);
    n01_registry_file::replace_registry(&fs, &entries).unwrap();
    answer("off");
    next("wefton setup --runtime pi.pi", false);
    answer("on");
    store(&project)
        .insert(
            "settled-replies",
            &InsertRecord {
                id: "r1".into(),
                fields: [(
                    "settled_at".into(),
                    JsonValue::String("2026-12-29T00:00:01Z".into()),
                )]
                .into(),
            },
        )
        .unwrap();
    next("wefton guide", true);
    admit(&fetch("1.12.0"), "1.12.0");
    assert!(old.is_file());
    next("wefton guide", true);
    route("another");
    key("another");
    next("wefton guide", true);
    let codex = manifest("openai.codex");
    mark_ready(&fs, &ready("openai.codex", &codex, "human:alice")).unwrap();
    next("wefton guide", true);
}
