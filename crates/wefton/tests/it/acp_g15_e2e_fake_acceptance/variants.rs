use super::*;
use serde_json::json;
pub(super) fn configure(s: &str, m: &mut Value) {
    match s {
        "dash" => m["id"] = "unverified.--demo".into(),
        "override" | "override_only" | "flag_effort" | "policy_effort" => {
            m["models"]["discover"] = json!({"kind":"static","ids":["m-a","m-b"]});
            m["effort"] =
                json!({"levels":{"low":"l","high":"h"},"apply":{"kind":"restart_arg","key":null}});
            m["launch"]["args"] = json!([
                "--trace-methods",
                "effort",
                "--effort={effort}",
                "--model={model}",
                "--",
                "tail"
            ]);
            m["launch"]["env"] = json!({"DEMO_HOME":"{login_dir}","DEMO_STATE":"{state_dir}"});
            m["login"]["linux"]["env"] = json!({"DEMO_LOGIN":"{login_dir}"});
            if s == "override_only" {
                m["launch"]["args"].as_array_mut().unwrap().truncate(4);
            }
        }
        "parser" => {
            m["launch"]["args"] = json!(["--trace-methods", "effort", "--chosen={model}"]);
            m["models"] = json!({"kind":"set_model","key":null,"discover":{"kind":"parser","parser":"id-label-lines","args":["models"]}})
        }
        "none" => {
            m["models"] = json!({"kind":"none","key":null});
            m["effort"] = json!({"levels":[],"apply":{"kind":"none","key":null}});
        }
        "file_presence" => {
            m["login"]["check"] = json!({"kind":"file_exists","command":"ready","args":[]});
        }
        "auth" | "auth_replace" | "health" => {
            if s != "health" {
                m["launch"]["args"] = json!(["--trace-methods", "auth_until_signed_in"]);
            }
            m["login"]["check"]["kind"] = "acp_auth".into();
            m["models"]["discover"] = json!({"kind":"static","ids":["m-a","m-b"]});
        }
        _ => {}
    }
}
/// A conversation goes on only with the settings it was opened with, unless
/// the runtime applies the changed effort to the resumed conversation. The
/// turn before this one had them; this caller runs the `restart_arg` case,
/// which respawns the same session id.
pub(super) fn other_effort(
    run: &impl Fn(&[&str]) -> Value,
    trace: &Path,
    same: &[&str],
    (leader, worker): (&Value, &Value),
) {
    let before = fs::read_to_string(trace).unwrap();
    assert!(
        before.rfind("session/load") > before.rfind("session/new"),
        "{before}"
    );
    let id = auth::new_turn(run, leader, worker);
    let mut args = same.to_vec();
    let at = args.iter().position(|arg| *arg == "--run-id").unwrap() + 1;
    args[at] = &id;
    *args.last_mut().unwrap() = "high";
    run(&args);
    let after = fs::read_to_string(trace).unwrap();
    let added = after.strip_prefix(&before).unwrap();
    // Right by design: this manifest (`restart_arg` with resume) applies a
    // changed effort to the resumed conversation, so the turn loads the old
    // session instead of opening a new one. Runtimes that cannot switch
    // still open a new conversation here (and say so).
    assert!(
        added.contains("session/load") && !added.contains("session/new"),
        "{added}"
    );
}
pub(super) fn cancel(
    home: &Path,
    trace: &Path,
    data: &Path,
    agent: &str,
    scenario: &str,
    call: impl FnOnce() -> std::process::Output + Send,
) {
    std::thread::scope(|scope| {
        let handle = scope.spawn(call);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(100);
        while !home.join("locked").exists()
            || !fs::read_to_string(trace)
                .unwrap_or_default()
                .contains("session/prompt")
        {
            if handle.is_finished() {
                panic!("the turn ended before it stalled: {:?}", handle.join());
            }
            assert!(std::time::Instant::now() < end, "no turn stalled");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let child = fs::File::open(home.join("child")).unwrap();
        assert!(matches!(
            child.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        if scenario != "expiry" {
            fs::remove_file(data.join(wefton_agents::agent_lock::agent_lock_path(PROJECT, agent)))
                .unwrap();
        }
        let o = handle.join().unwrap();
        if scenario != "expiry" {
            assert!(
                !o.status.success()
                    && String::from_utf8_lossy(&o.stderr).contains("agent_lock_lost"),
                "{o:?}"
            );
        }
        assert!(
            fs::read_to_string(trace)
                .unwrap()
                .contains("session/cancel")
        );
        if scenario == "cancel" {
            assert_eq!(
                fs::read_to_string(home.join("settled")).unwrap(),
                "cancelled"
            );
        }
        child.try_lock().expect("fixture process still alive");
    });
    // Fence loss masks the transport outcome on stderr. Check what the
    // host actually recorded, independently of the fake CLI's marker.
    let mut services = compose(data);
    let store = services
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let rows = store
        .list("host-run-records", &|row| {
            row.fields.get("agentId") == Some(&text(agent))
        })
        .unwrap();
    let record = |kind: &str| {
        rows.iter()
            .find(|row| row.fields.get("kind") == Some(&text(kind)))
            .unwrap_or_else(|| panic!("missing {kind} for {agent}"))
    };
    assert_eq!(record("cleanup").fields["result"], text("verified_stopped"));
    if scenario == "expiry" {
        let turn = record("native-rpc");
        println!(
            "deadline result={:?} reason={:?} cleanup={:?}",
            turn.fields["result"],
            turn.fields["reason"],
            record("cleanup").fields["result"]
        );
        assert_eq!(turn.fields["result"], text("timed_out"));
        assert!(
            ["timeout_idle", "timeout_total"]
                .iter()
                .any(|reason| turn.fields["reason"] == text(reason)),
            "{turn:?}"
        );
    }
    if scenario == "cancel" {
        let turn = record("native-rpc");
        assert_eq!(turn.fields["result"], text("cancelled"));
        assert_eq!(turn.fields["reason"], text("cancelled"));
    }
    close(&mut services);
}
#[test]
fn real_iso_session_catalog_must_offer_models() {
    if !super::nested_bwrap_available() {
        return;
    }
    refused_catalog("empty_catalog")
}
#[test]
fn real_iso_slow_catalog_probe_times_out() {
    if !super::nested_bwrap_available() {
        return;
    }
    refused_catalog("slow_catalog")
}
#[test]
fn real_iso_parser_catalog_must_offer_models() {
    if !super::nested_bwrap_available() {
        return;
    }
    refused_catalog("empty-models")
}
fn refused_catalog(s: &str) {
    let f = AddFixture::new();
    let mut m: Value = serde_json::from_str(DEMO).unwrap();
    if s == "empty-models" {
        configure("parser", &mut m);
        m["models"]["discover"]["args"] = json!([s]);
    } else {
        m["launch"]["args"] = json!([s]);
    }
    let o = f.add(&m.to_string());
    assert!(!o.status.success(), "{s} {o:?}");
    assert!(
        String::from_utf8_lossy(&o.stderr).contains(if s == "slow_catalog" {
            "timeout"
        } else {
            "runtime_model_id_unconfirmed"
        }),
        "{o:?}"
    );
    assert!(!f.data.join("community-admissions.json").exists());
}
#[test]
fn real_iso_turn_overrides_rebuild_launch_arguments() {
    lifecycle("override_only")
}
pub(super) fn reset_access(path: &Path) {
    let control = path.with_file_name("access-control");
    fs::write(&control, b"access").unwrap();
    reset_timestamp(&control);
    fs::read(&control).unwrap();
    assert!(
        fs::metadata(&control).unwrap().accessed().unwrap() > std::time::UNIX_EPOCH,
        "mount does not record access times"
    );
    reset_timestamp(path);
}
fn reset_timestamp(path: &Path) {
    fs::File::open(path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_accessed(std::time::UNIX_EPOCH))
        .unwrap();
}
pub(super) fn assert_unread(path: &Path) {
    assert_eq!(
        fs::metadata(path).unwrap().accessed().unwrap(),
        std::time::UNIX_EPOCH,
        "healthy dispatch read a peer binary"
    );
}
#[test]
fn real_iso_runtime_name_with_leading_dashes_is_data() {
    lifecycle("dash");
}
#[test]
fn real_iso_mapped_effort_and_guest_environment_survive_restart() {
    lifecycle("override");
}
#[test]
fn real_iso_discovered_model_reaches_launch_and_session() {
    lifecycle("parser");
}
#[test]
fn real_iso_omitted_effort_uses_runtime_default() {
    lifecycle("omitted");
}
#[test]
fn real_iso_runtime_controls_model_and_effort() {
    lifecycle("none");
}
#[test]
fn real_iso_sign_in_health_tracks_successful_open() {
    lifecycle("health");
}
#[test]
fn real_iso_sign_in_retries_on_next_open() {
    lifecycle("auth");
}
#[test]
fn real_iso_stale_peer_does_not_block_healthy_dispatch() {
    lifecycle("peer");
}
#[test]
fn real_iso_task_history_keeps_admission_labels() {
    lifecycle("history");
}
#[test]
fn real_iso_all_attempt_records_include_admission() {
    lifecycle("records");
}
#[test]
fn real_iso_changed_manifest_invalidates_model_receipt() {
    lifecycle("receipt");
}
#[test]
fn real_iso_permission_unknown_session_is_recorded() {
    lifecycle("permission_unknown");
}
#[test]
fn real_iso_permission_missing_tool_call_is_recorded() {
    lifecycle("permission_null");
}

#[test]
fn real_iso_permission_unrecognized_read_options() {
    lifecycle("permission_read_other")
}
#[test]
fn real_iso_permission_unrecognized_edit_options() {
    lifecycle("permission_edit_other")
}
#[test]
fn real_iso_permission_empty_allow_id() {
    lifecycle("permission_read_empty_id")
}
#[test]
fn real_iso_permission_read_inside_workspace() {
    lifecycle("permission_read")
}
