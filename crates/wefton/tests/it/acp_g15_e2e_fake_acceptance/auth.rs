use super::*;

#[test]
fn real_iso_replacement_does_not_inherit_failed_sign_in() {
    lifecycle("auth_replace")
}
#[test]
fn real_iso_file_presence_is_rechecked_on_spawn() {
    lifecycle("file_presence")
}

pub(super) fn check(
    dir: &Path,
    args: &[&str],
    (leader, worker): (&Value, &Value),
    call: impl Fn(&[&str]) -> std::process::Output,
    run: impl Fn(&[&str]) -> Value,
    replace: bool,
) {
    let login = dir.join("data/logins/community/unverified.demo");
    let data = dir.join("data");
    let methods = || fs::read_to_string(login.join("methods")).unwrap();
    let status = || run(&["status"])["runtime_admissions"][0].clone();
    let doctor = || {
        let o = call(&["doctor", "--no-canary"]);
        let v: Value = serde_json::from_slice(&o.stdout).unwrap();
        v["turn"]["registered"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["runtime"] == "unverified.demo")
            .unwrap()
            .clone()
    };
    let reinstall = |working: bool| {
        run(&[
            "runtime",
            "community",
            "remove",
            "--runtime",
            "unverified.demo",
        ]);
        assert!(!data.join(".acp-health-unverified.demo").exists());
        let bin = dir.join("wefton-fake-acp");
        let path = dir.join("manifest.json");
        if working {
            let m = fs::read_to_string(&path)
                .unwrap()
                .replace("auth_until_signed_in", "ok");
            fs::write(&path, m).unwrap();
        }
        run(&[
            "runtime",
            "community",
            "add",
            "--manifest",
            "manifest.json",
            "--runtime-binary",
            bin.to_str().unwrap(),
            "--pin-sha256",
            &digest_bytes(&fs::read(&bin).unwrap()),
            "--accept-unverified",
        ]);
        assert_eq!(status()["login_health"], "unknown");
    };
    let mut run_id = worker["runId"].as_str().unwrap().to_owned();
    let attempt_turn = |id: &str| {
        let mut args = args.to_vec();
        *args.last_mut().unwrap() = id;
        call(&args)
    };
    for attempt in 1..=2 {
        let o = attempt_turn(&run_id);
        let error = String::from_utf8_lossy(&o.stderr);
        assert!(
            !o.status.success()
                && error.contains("acp_auth_required")
                && error.contains("Run demo login."),
            "{o:?}"
        );
        assert_eq!(methods().matches("session/new").count(), attempt);
        assert!(!methods().contains("session/prompt"));
        for row in [status(), doctor()] {
            assert_eq!(row["login_health"], "not_logged_in", "{row}");
            assert_eq!(row["login_hint"], "Run demo login.");
            assert_eq!(row["ready"], true);
        }
        if replace {
            reinstall(true);
        }
        run_id = new_turn(&run, leader, worker);
        if replace {
            break;
        }
    }
    if !replace {
        let signed_in = run(&[
            "runtime",
            "community",
            "login",
            "--runtime",
            "unverified.demo",
        ]);
        assert_eq!(signed_in["runtime_id"], "unverified.demo");
    }
    let o = attempt_turn(&run_id);
    assert!(o.status.success(), "{o:?}");
    assert_eq!(methods().matches("session/prompt").count(), 1);
    assert_eq!(status()["login_health"], "ok");
    assert_eq!(doctor()["login_health"], "ok");
    if !replace {
        let records = data.join("community-admissions.json");
        let original = fs::read(&records).unwrap();
        let mut changed: Value = serde_json::from_slice(&original).unwrap();
        changed[0]["admitted_at"] = "unix:1".into();
        fs::write(&records, changed.to_string()).unwrap();
        assert_eq!(status()["login_health"], "unknown");
        fs::write(&records, original).unwrap();
        assert_eq!(status()["login_health"], "ok");
        reinstall(false);
    }
}

pub(super) fn new_turn(run: &impl Fn(&[&str]) -> Value, leader: &Value, worker: &Value) -> String {
    run(&[
        "agent",
        "ask",
        "--project",
        PROJECT,
        "--agent",
        worker["agentId"].as_str().unwrap(),
        "--task",
        worker["taskId"].as_str().unwrap(),
        "--from",
        leader["agentId"].as_str().unwrap(),
    ])["runId"]
        .as_str()
        .unwrap()
        .to_owned()
}
