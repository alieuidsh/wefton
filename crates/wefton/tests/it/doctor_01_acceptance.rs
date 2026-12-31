//! ACCEPTANCE:

fn run_doctor_output_with(
    data: &std::path::Path,
    lang: &str,
    extra_env: impl IntoIterator<Item = (&'static str, &'static str)>,
) -> std::process::Output {
    let binary = env!("CARGO_BIN_EXE_wefton");
    let mut command = wefton_testkit::command_from(binary);
    command
        .arg("doctor")
        .arg("--no-canary")
        .arg("--data-dir")
        .arg(data)
        .env("WEFTON_LANG", lang);
    for (key, value) in extra_env {
        command.env(key, value);
    }
    command.output().unwrap()
}

#[cfg(target_os = "linux")]
fn run_doctor(data: &std::path::Path, lang: &str) -> serde_json::Value {
    let output = run_doctor_output_with(
        data,
        lang,
        [
            ("WEFTON_DOCTOR_DNS_HOST", "127.0.0.1"),
            ("WEFTON_DOCTOR_DNS_TIMEOUT_MS", "2000"),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        !stdout.trim().is_empty(),
        "doctor {lang} produced no JSON: status={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_str(&stdout).unwrap()
}

/// A mounted Windows drive (any letter): 9p `aname=drvfs`, or `drvfs`
/// (WSL1). Decided by what is mounted.
#[cfg(target_os = "linux")]
fn windows_drive_mounted() -> bool {
    let Ok(table) = std::fs::read_to_string("/proc/self/mountinfo") else {
        return false;
    };
    table.lines().any(|line| {
        let Some((_, after)) = line.split_once(" - ") else {
            return false;
        };
        let mut rest = after.split(' ');
        let (filesystem, _source) = (rest.next().unwrap_or_default(), rest.next());
        filesystem == "drvfs"
            || (filesystem == "9p"
                && rest.any(|item| {
                    item.split(',')
                        .any(|option| option == "aname=drvfs" || option.starts_with("aname=drvfs;"))
                }))
    })
}

#[cfg(target_os = "linux")]
fn linux_scopes_are_bilingual(data: &std::path::Path) {
    let en = run_doctor(data, "en");
    let zh = run_doctor(data, "zh-TW");
    let en_turn = en["turn"]["scope"].as_str().unwrap();
    let zh_turn = zh["turn"]["scope"].as_str().unwrap();
    assert!(
        en_turn.contains("Host and sandbox checks only"),
        "{en_turn}"
    );
    assert!(zh_turn.contains("僅限主機與沙箱檢查"), "{zh_turn}");
    assert_ne!(en_turn, zh_turn);
    let en_rust = en["rustToolchain"]["scope"].as_str().unwrap();
    let zh_rust = zh["rustToolchain"]["scope"].as_str().unwrap();
    assert!(en_rust.contains("Projection plan"), "{en_rust}");
    assert!(zh_rust.contains("投影計畫"), "{zh_rust}");
    assert_ne!(en_rust, zh_rust);
    let registered = zh["turn"]["registered"].as_array().unwrap();
    let agy = registered
        .iter()
        .find(|entry| entry["runtime"] == "google.agy")
        .expect("agy registered row");
    let zh_login = agy["loginCheck"].as_str().unwrap();
    assert!(zh_login.contains("僅在設定期間"), "{zh_login}");
    let pi = registered
        .iter()
        .find(|entry| entry["runtime"] == "pi.pi")
        .expect("pi registered row");
    assert_eq!(pi["loginFilePresent"], serde_json::Value::Null);
    let zh_pi = pi["loginCheck"].as_str().unwrap();
    assert!(zh_pi.contains("api-route list"), "{zh_pi}");
    let en_registered = en["turn"]["registered"].as_array().unwrap();
    let en_agy = en_registered
        .iter()
        .find(|entry| entry["runtime"] == "google.agy")
        .expect("agy registered row");
    let en_login = en_agy["loginCheck"].as_str().unwrap();
    assert!(en_login.contains("during setup only"), "{en_login}");
    assert_ne!(en_login, zh_login);
    let en_pi = en_registered
        .iter()
        .find(|entry| entry["runtime"] == "pi.pi")
        .expect("pi registered row");
    let en_pi_login = en_pi["loginCheck"].as_str().unwrap();
    assert!(en_pi_login.contains("api-route list"), "{en_pi_login}");
    assert_ne!(en_pi_login, zh_pi);
}

/// On Windows doctor reports the data folder, the runtimes and DNS, and checks the sandbox
/// access ledger and the red-list ledger, in one JSON report; a data folder with neither
/// ledger has nothing to repair there.
#[cfg(not(target_os = "linux"))]
fn windows_doctor_is_served(data: &std::path::Path) {
    for lang in ["en", "zh-TW"] {
        let output = run_doctor_output_with(
            data,
            lang,
            [
                ("WEFTON_DOCTOR_DNS_HOST", "127.0.0.1"),
                ("WEFTON_DOCTOR_DNS_TIMEOUT_MS", "2000"),
            ],
        );
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(
            matches!(output.status.code(), Some(0) | Some(1)),
            "doctor {lang} runs natively on Windows: {} {stdout}",
            String::from_utf8_lossy(&output.stderr),
        );
        let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(value["ok"].is_boolean(), "{value}");
        assert_eq!(
            output.status.code(),
            Some(if value["ok"].as_bool().unwrap() { 0 } else { 1 }),
            "doctor {lang} exit matches ok: {value}",
        );
        assert_eq!(value["dns"]["host"], "127.0.0.1", "{value}");
        assert_eq!(value["dns"]["outcome"], "dns_ok", "{value}");
        assert!(value["runtimes"].is_array(), "{value}");
        let zh = value["dns"]["message_zh_tw"].as_str().unwrap();
        assert!(zh.chars().any(|c| (c as u32) > 0x7F), "{value}");
        assert_eq!(value["aclLedger"]["installed"], false, "{value}");
        assert_eq!(value["redList"]["present"], false, "{value}");
        // Before setup: agents would run under a restricted token, and there is no key yet and
        // nothing to act on.
        assert_eq!(value["sandbox"]["network_enforcement"], "none", "{value}");
        assert!(value["sandbox"]["processContainer"].is_object(), "{value}");
        assert_eq!(value["sandbox"]["tokenMode"], "restricted", "{value}");
        assert_eq!(value["sandbox"]["leaderKey"], "missing", "{value}");
        assert_eq!(
            value["sandbox"]["openItems"],
            serde_json::json!([]),
            "{value}"
        );
        let message = value["message"].as_str().unwrap();
        assert!(message.contains("matches the disk"), "{message}");
        assert!(message.contains("與磁碟一致"), "{message}");
    }
}

#[cfg(target_os = "linux")]
fn doctor_dns_section(output: &std::process::Output) -> serde_json::Value {
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    value.get("dns").cloned().expect("doctor dns section")
}

#[cfg(target_os = "linux")]
fn assert_dns_bilingual(dns: &serde_json::Value) {
    let en = dns["message"].as_str().unwrap();
    let zh = dns["message_zh_tw"].as_str().unwrap();
    assert!(!en.is_empty(), "{dns}");
    assert!(
        zh.chars().any(|c| (c as u32) > 0x7F),
        "dns zh-TW line is not Chinese: {dns}"
    );
    assert_ne!(en, zh, "{dns}");
}

#[cfg(target_os = "linux")]
fn strict_data_dir() -> (tempfile::TempDir, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt as _;
    let guard = tempfile::tempdir().unwrap();
    let data = guard.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    (guard, data)
}

#[cfg(target_os = "linux")]
#[test]
fn doctor_shows_setup_attempts_in_order() {
    let (_guard, data) = strict_data_dir();
    std::fs::create_dir_all(data.join("runtimes")).unwrap();
    std::fs::write(
        data.join("runtimes").join("setup-attempts.json"),
        r#"{"pi.pi":[{"at":1,"kind":"fetch","version":"1.10.0","address":"http://127.0.0.1:9/pi.tgz","outcome":"unreachable"}]}"#,
    )
    .unwrap();
    let summary = run_doctor(&data, "en");
    assert_eq!(
        summary["setupAttempts"]["pi.pi"][0]["outcome"], "unreachable",
        "{summary}"
    );
    assert_eq!(
        summary["setupAttempts"]["pi.pi"][0]["address"], "http://127.0.0.1:9/pi.tgz",
        "{summary}"
    );
    assert_eq!(
        summary["projectNetworks"],
        serde_json::json!({"projects": {}, "truncated": false}),
        "{summary}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn doctor_reports_shared_network_abstract_scope() {
    // Pinned: the exact sentences per kernel state, in both languages. Red
    // when the scoped/unscoped pair is swapped or a part is dropped: both
    // languages name loopback servers, abstract-socket services such as
    // desktop and session bus, and other services of the same user.
    const SCOPED_EN: &str = "Full-network turns reach loopback servers; abstract-socket services outside the turn such as desktop, session bus and other services of the same user are cut off.";
    const UNSCOPED_EN: &str = "Full-network turns reach loopback servers and abstract-socket services such as desktop, session bus and other services of the same user on this computer.";
    const SCOPED_ZH: &str = "完整網路的回合可連上 loopback 伺服器；回合外的抽象 socket 服務（例如桌面、工作階段匯流排及同一使用者的其他服務）已被隔離。";
    const UNSCOPED_ZH: &str = "完整網路的回合可連上這台電腦的 loopback 伺服器，以及桌面、工作階段匯流排等同一使用者的其他抽象 socket 服務。";
    for part in [
        "loopback",
        "abstract-socket",
        "desktop",
        "session bus",
        "same user",
    ] {
        assert!(SCOPED_EN.contains(part), "pinned EN lost {part:?}");
        assert!(UNSCOPED_EN.contains(part), "pinned EN lost {part:?}");
    }
    for part in [
        "loopback",
        "抽象 socket",
        "桌面",
        "工作階段匯流排",
        "同一使用者",
        "其他",
    ] {
        assert!(SCOPED_ZH.contains(part), "pinned zh-TW lost {part:?}");
        assert!(UNSCOPED_ZH.contains(part), "pinned zh-TW lost {part:?}");
    }
    assert!(SCOPED_EN.contains("cut off") && !SCOPED_EN.contains("on this computer"));
    assert!(UNSCOPED_EN.contains("on this computer") && !UNSCOPED_EN.contains("cut off"));
    assert!(SCOPED_ZH.contains("已被隔離") && !SCOPED_ZH.contains("這台電腦"));
    assert!(UNSCOPED_ZH.contains("這台電腦") && !UNSCOPED_ZH.contains("已被隔離"));
    let (_guard, data) = strict_data_dir();
    let value = run_doctor(&data, "en");
    let scoped = wefton_isolation_backends::desktop_launch::landlock_scoping_available();
    assert_eq!(
        value["sharedNetwork"]["abstractSocketScope"],
        serde_json::json!(scoped),
        "{value}"
    );
    let message = value["sharedNetwork"]["message"].as_str().unwrap();
    let zh = value["sharedNetwork"]["message_zh_tw"].as_str().unwrap();
    let (expect_en, expect_zh) = if scoped {
        (SCOPED_EN, SCOPED_ZH)
    } else {
        (UNSCOPED_EN, UNSCOPED_ZH)
    };
    assert_eq!(message, expect_en, "EN sharedNetwork message");
    assert_eq!(zh, expect_zh, "zh-TW sharedNetwork message");
    assert_ne!(message, zh);
}

#[test]
fn shared_network_docs_name_the_same_reach_in_both_languages() {
    // Pinned: both docs name loopback servers, abstract-socket services
    // such as desktop and session bus, other services of the same user,
    // and the doctor field. Red when a doc loses a part.
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    let en = std::fs::read_to_string(root.join("docs/community-runtime.md")).unwrap();
    let zh = std::fs::read_to_string(root.join("docs/community-runtime.zh-TW.md")).unwrap();
    for part in [
        "loopback",
        "abstract-socket",
        "desktop",
        "session bus",
        "same user",
        "sharedNetwork.abstractSocketScope",
    ] {
        assert!(en.contains(part), "EN doc lost {part:?}");
    }
    for part in [
        "loopback",
        "抽象 socket",
        "桌面",
        "工作階段匯流排",
        "同一使用者",
        "sharedNetwork.abstractSocketScope",
    ] {
        assert!(zh.contains(part), "zh-TW doc lost {part:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn doctor_dns_probe_reports_loopback_ok() {
    let (_guard, data) = strict_data_dir();
    for lang in ["en", "zh-TW"] {
        let output = run_doctor_output_with(
            &data,
            lang,
            [
                ("WEFTON_DOCTOR_DNS_HOST", "127.0.0.1"),
                ("WEFTON_DOCTOR_DNS_TIMEOUT_MS", "2000"),
            ],
        );
        assert!(
            output.status.success(),
            "doctor {lang} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let dns = doctor_dns_section(&output);
        assert_eq!(dns["host"], "127.0.0.1", "{dns}");
        assert_eq!(dns["outcome"], "dns_ok", "{dns}");
        assert_dns_bilingual(&dns);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn doctor_dns_failure_is_classified_not_ok() {
    let (_guard, data) = strict_data_dir();
    for lang in ["en", "zh-TW"] {
        let output = run_doctor_output_with(
            &data,
            lang,
            [
                ("WEFTON_DOCTOR_DNS_HOST", "unresolvable.invalid"),
                ("WEFTON_DOCTOR_DNS_TIMEOUT_MS", "3000"),
            ],
        );
        assert!(
            output.status.success(),
            "doctor {lang} reports dns without failing: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let dns = doctor_dns_section(&output);
        let outcome = dns["outcome"].as_str().unwrap();
        assert!(
            ["dns_unresolvable", "dns_resolver_unreachable"].contains(&outcome),
            "dns failure is classified distinctly from ok: {dns}"
        );
        assert_dns_bilingual(&dns);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn doctor_reports_the_live_wsl_status() {
    let (_guard, data) = strict_data_dir();
    let report = run_doctor(&data, "en");
    let wsl = &report["wsl"];
    let osrelease = std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .unwrap_or_default()
        .to_lowercase();
    let expect_wsl2 = osrelease.contains("microsoft-standard-wsl2");
    let expect_wsl1 = !expect_wsl2 && osrelease.contains("microsoft");
    assert_eq!(wsl["detected"], expect_wsl2 || expect_wsl1, "{wsl}");
    assert_eq!(
        wsl["version"],
        if expect_wsl2 {
            serde_json::json!(2)
        } else if expect_wsl1 {
            serde_json::json!(1)
        } else {
            serde_json::Value::Null
        },
        "{wsl}"
    );
    assert_eq!(
        wsl["systemd"],
        std::path::Path::new("/run/systemd/system").is_dir(),
        "{wsl}"
    );
    if expect_wsl2 {
        // Distro-only items appear only with distro signals (a mounted
        // drive, the live interop rule, or the distro runtime folder);
        // a container under the WSL kernel has none and earns none.
        let distro = windows_drive_mounted()
            || wefton_isolation_backends::wsl::windows_interop_active()
            || std::path::Path::new("/run/WSL").is_dir();
        let faults = report["platform_faults"].as_array().unwrap();
        let codes: Vec<&str> = faults
            .iter()
            .filter_map(|fault| fault["code"].as_str())
            .collect();
        assert!(!codes.contains(&"wsl1_unsupported"), "{codes:?}");
        assert!(!codes.contains(&"wsl_systemd_off"), "{codes:?}");
        let steps = report["human_steps"].as_array().unwrap();
        assert_eq!(
            steps.iter().any(|step| step["code"] == "wsl_systemd_off"),
            distro && !std::path::Path::new("/run/systemd/system").is_dir(),
            "{steps:?}"
        );
        let memory_mib = wsl["memoryMiB"].as_u64().unwrap_or(0);
        assert!(memory_mib > 0, "{wsl}");
        assert_eq!(
            steps.iter().any(|step| step["code"] == "wsl_memory_low"),
            distro && memory_mib < 8192,
            "{steps:?}"
        );
    }
    if expect_wsl1 {
        let faults = report["platform_faults"].as_array().unwrap();
        assert!(
            faults
                .iter()
                .any(|fault| fault["code"] == "wsl1_unsupported"),
            "WSL1 is refused with the reason: {faults:?}"
        );
        assert_eq!(report["ok"], false);
    }
}

#[test]
fn doctor_scope_and_login_check_are_bilingual() {
    let guard = tempfile::tempdir().unwrap();
    let data = guard.path().join("data");
    std::fs::create_dir_all(data.join("runtimes")).unwrap();
    std::fs::write(
        data.join("runtimes/registry.json"),
        serde_json::json!({
            "version": 1,
            "runtimes": [{
                "id": "google.agy",
                "state": "READY",
                "plugin_version": "1.5.30",
            }, {
                "id": "pi.pi",
                "state": "READY",
                "plugin_version": "1.10.0",
            }],
        })
        .to_string(),
    )
    .unwrap();
    #[cfg(target_os = "linux")]
    linux_scopes_are_bilingual(&data);
    #[cfg(not(target_os = "linux"))]
    windows_doctor_is_served(&data);
}

/// `doctor` says whether this binary has the browser linked in. The test
/// binary is the main-workspace build, so it says it has none; the
/// published program with the engine says it is ready (proven on the
/// installed release binary, not here).
#[test]
fn doctor_reports_browser_build_state() {
    let guard = tempfile::tempdir().unwrap();
    let data = guard.path().join("data");
    #[cfg(target_os = "linux")]
    let value = run_doctor(&data, "en");
    #[cfg(not(target_os = "linux"))]
    let value: serde_json::Value = {
        let output = run_doctor_output_with(
            &data,
            "en",
            [
                ("WEFTON_DOCTOR_DNS_HOST", "127.0.0.1"),
                ("WEFTON_DOCTOR_DNS_TIMEOUT_MS", "2000"),
            ],
        );
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        serde_json::from_str(&stdout).unwrap()
    };
    assert_eq!(value["browser"]["ready"], false, "{value}");
    assert_eq!(
        value["browser"]["reason"], "browser_not_built_in",
        "{value}"
    );
}

/// `doctor` names a paid key variable it finds and never prints its value.
#[cfg(target_os = "linux")]
#[test]
fn doctor_names_ignored_paid_keys_without_their_values() {
    let data = tempfile::tempdir().unwrap();
    for (lang, word) in [("en", "ignores"), ("zh-TW", "忽略")] {
        let output = run_doctor_output_with(
            data.path(),
            lang,
            [
                ("META_API_KEY", "made-up-paid-value"),
                ("WEFTON_DOCTOR_DNS_HOST", "127.0.0.1"),
                ("WEFTON_DOCTOR_DNS_TIMEOUT_MS", "2000"),
            ],
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stdout.contains("made-up-paid-value") && !stderr.contains("made-up-paid-value"));
        let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let ignored = &report["ignoredVariables"];
        assert!(
            ignored["names"]
                .as_array()
                .unwrap()
                .contains(&"META_API_KEY".into()),
            "{stdout}"
        );
        assert!(
            ignored["message"].as_str().unwrap().contains(word),
            "{stdout}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_doctor_reports_confinement_inside_a_turn_sandbox() {
    use std::path::{Path, PathBuf};
    // Doctor must run even where the wall refuses (it reports the
    // refusal's cause): the same binary on this host and in a
    // turn-shaped sandbox with both kernel signs.
    assert!(
        Path::new("/usr/bin/bwrap").is_file(),
        "doctor confinement needs bwrap"
    );
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_wefton"));
    let (_guard, data) = strict_data_dir();
    let confined_here = wefton_cli::sandbox_role::kernel_confined_here();
    let host = run_doctor(&data, "en");
    assert_eq!(
        host.get("confinement")
            .and_then(|section| section.get("confined"))
            .and_then(|confined| confined.as_bool()),
        confined_here.then_some(true),
        "the host report matches this host: {host}"
    );
    // The turn shape: production mounts, no channel, isolated
    // network, the fixture bound where doctor is told.
    let work = tempfile::tempdir().unwrap();
    let repo = work.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let mut mounts = wefton_isolation_backends::bwrap_launch::scoped_mounts_with_network(
        &repo,
        None,
        &binary,
        false,
        &[],
        Path::new("/work"),
        None,
        true,
    )
    .expect("doctor mounts build");
    mounts.push("--unshare-net".to_owned());
    mounts.extend(
        ["--bind", data.to_str().unwrap(), "/tmp/data"]
            .iter()
            .map(|word| (*word).to_owned()),
    );
    wefton_isolation_backends::launch_table::Launch::linux_agent("worker")
        .admit(&mounts)
        .expect("the doctor launch passes its own table");
    mounts.extend(
        [
            "--clearenv",
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--setenv",
            "WEFTON_LANG",
            "en",
            "--setenv",
            "HOME",
            "/tmp",
            "--setenv",
            "TMPDIR",
            "/tmp",
            "--chdir",
            "/tmp",
            "--",
            binary.to_str().unwrap(),
            "doctor",
            "--no-canary",
            "--data-dir",
            "/tmp/data",
        ]
        .iter()
        .map(|word| (*word).to_owned()),
    );
    let mut sealed =
        wefton_isolation_backends::sealed_command::SealedCommand::bwrap("/usr/bin/bwrap", true);
    sealed.args(&mounts);
    let output = sealed.output().expect("confined doctor runs");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let summary: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "doctor prints JSON when confined: status={} stderr={}",
            output.status,
            stderr.chars().take(500).collect::<String>()
        )
    });
    assert_eq!(
        summary["confinement"]["confined"],
        serde_json::json!(true),
        "{summary}"
    );
    let message = summary["confinement"]["message"].as_str().unwrap();
    let zh = summary["confinement"]["message_zh_tw"].as_str().unwrap();
    assert!(message.contains("ordinary terminal"), "{message}");
    assert!(zh.contains("終端機"), "{zh}");
}

#[cfg(target_os = "linux")]
#[test]
fn doctor_names_api_routes_and_their_charge() {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{InsertRecord, StorePort};
    let data = tempfile::tempdir().unwrap();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.path().to_path_buf(),
            lock_timeout: std::time::Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        });
    store
        .insert(
            "api-routes",
            &InsertRecord {
                id: "groq".into(),
                fields: [
                    (
                        "baseUrl".into(),
                        JsonValue::String("https://api.groq.com/openai/v1/".into()),
                    ),
                    (
                        "model".into(),
                        JsonValue::String("openai/gpt-oss-20b".into()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    store
        .insert(
            "api-route-lists",
            &InsertRecord {
                id: "mix".into(),
                fields: [(
                    "entries".into(),
                    JsonValue::Array(vec![JsonValue::Object(
                        [
                            ("provider".to_string(), JsonValue::String("groq".into())),
                            (
                                "model".to_string(),
                                JsonValue::String("openai/gpt-oss-20b".into()),
                            ),
                        ]
                        .into(),
                    )]),
                )]
                .into(),
            },
        )
        .unwrap();
    let report = run_doctor(data.path(), "en");
    let routes = &report["apiRoutes"];
    let route = |name: &str| {
        routes["routes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == name)
            .unwrap_or_else(|| panic!("no {name} route: {routes}"))
            .clone()
    };
    assert_eq!(route("mix")["dayUsed"], 0);
    assert_eq!(route("mix")["dayLimit"], "off");
    // The single key is a route too, with the default limit of a key.
    assert_eq!(route("groq")["entries"].as_array().unwrap().len(), 1);
    assert_eq!(route("groq")["dayLimit"], 20_000_000);
    assert!(
        routes["message"].as_str().unwrap().contains("charges"),
        "{report}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn doctor_reports_the_last_launch_steps() {
    let data = tempfile::tempdir().unwrap();
    std::fs::write(
        data.path().join("launch-times.log"),
        "agent_a view 12\nagent_a outer_check 34\n",
    )
    .unwrap();
    let summary = run_doctor(data.path(), "en");
    let steps = &summary["lastLaunchStepsMs"];
    assert_eq!(steps["view"].as_u64(), Some(12), "{summary}");
    assert_eq!(steps["outer_check"].as_u64(), Some(34), "{summary}");
}

#[cfg(target_os = "linux")]
#[test]
fn doctor_names_review_violations_and_library_gaps() {
    use wefton_state_ports::store::StorePort as _;
    let (_guard, data) = strict_data_dir();
    // An old (v3) project store that already breaks the delivery rule.
    let store_dir = data.join("projects").join("p1");
    std::fs::create_dir_all(&store_dir).unwrap();
    let db = rusqlite::Connection::open(store_dir.join("wefton.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE records (
             collection TEXT NOT NULL, id TEXT NOT NULL, version INTEGER NOT NULL,
             body TEXT NOT NULL, protected_pending INTEGER NOT NULL DEFAULT 0,
             PRIMARY KEY (collection, id));
         PRAGMA user_version = 3;",
    )
    .unwrap();
    for id in ["d1", "d2"] {
        db.execute(
            "INSERT INTO records(collection,id,version,body) VALUES('review-outbox',?1,1,'{\"task\":\"t\",\"revision\":1,\"part\":\"_single\",\"reviewer\":\"r\",\"request\":\"q\"}')",
            [id],
        )
        .unwrap();
    }
    drop(db);
    // Opening migrates the store and records the violating rows.
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: store_dir,
            lock_timeout: std::time::Duration::from_secs(30),
            max_cache_bytes: 0,
        });
    store
        .insert(
            "tasks",
            &wefton_state_ports::store::InsertRecord {
                id: "t".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    // A library whose chunks lost their keyword rows.
    let lib_dir = data.join("libraries").join("kb");
    std::fs::create_dir_all(&lib_dir).unwrap();
    let lib = rusqlite::Connection::open(lib_dir.join("library.db")).unwrap();
    lib.execute_batch(
        "CREATE TABLE files(path TEXT PRIMARY KEY, content_hash TEXT NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL);
         CREATE TABLE chunks(id INTEGER PRIMARY KEY, path TEXT NOT NULL, ord INTEGER NOT NULL, heading_path TEXT NOT NULL, line_start INTEGER NOT NULL, line_end INTEGER NOT NULL, content_hash TEXT NOT NULL, text TEXT NOT NULL, meta TEXT NOT NULL DEFAULT '{}');
         INSERT INTO files(path, content_hash, size, mtime_ns) VALUES ('a.md', 'h', 1, 0);
         INSERT INTO chunks(path, ord, heading_path, line_start, line_end, content_hash, text) VALUES ('a.md', 0, '', 1, 1, 'h', 'one'), ('a.md', 1, '', 2, 2, 'h', 'two');",
    )
    .unwrap();
    drop(lib);
    let value = run_doctor(&data, "en");
    let violations = &value["reviewConstraintViolations"];
    assert_eq!(violations["total"], serde_json::json!(2), "{value}");
    let rows: Vec<(String, String, String)> = violations["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["collection"].as_str().unwrap().to_owned(),
                row["id"].as_str().unwrap().to_owned(),
                row["violated"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (
                "review-outbox".to_owned(),
                "d1".to_owned(),
                "review_delivery".to_owned()
            ),
            (
                "review-outbox".to_owned(),
                "d2".to_owned(),
                "review_delivery".to_owned()
            ),
        ],
        "{value}"
    );
    let gaps = &value["libraryKeywordGaps"];
    assert_eq!(gaps["total"], serde_json::json!(1), "{value}");
    assert_eq!(gaps["libraries"][0]["library"], serde_json::json!("kb"));
    assert_eq!(
        gaps["libraries"][0]["chunksMissingIndex"],
        serde_json::json!(2)
    );
    assert!(
        value["reviewConstraintViolations"]["message"]
            .as_str()
            .unwrap()
            .contains("only-once"),
        "{value}"
    );
    let zh = run_doctor(&data, "zh-TW");
    assert!(
        zh["reviewConstraintViolations"]["message"]
            .as_str()
            .unwrap()
            .contains("唯一性"),
        "{zh}"
    );
    assert!(
        zh["libraryKeywordGaps"]["message"]
            .as_str()
            .unwrap()
            .contains("關鍵字"),
        "{zh}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn doctor_omits_store_sections_when_healthy() {
    let (_guard, data) = strict_data_dir();
    let value = run_doctor(&data, "en");
    assert!(
        value.get("reviewConstraintViolations").is_none(),
        "no violations, no section: {value}"
    );
    assert!(
        value.get("libraryKeywordGaps").is_none(),
        "no gaps, no section: {value}"
    );
}

/// Above fifty run slices the doctor counts them; its cleaning command
/// removes the crash leftovers among them. The planted slices are this
/// test's own units (pid in the name), reverted on every path. Their
/// data folder exists until this test's own clean: crashed-leftovers
/// bait is global, and another test's sweep (every runner start sweeps)
/// would otherwise eat them mid-test and the count would fall back to
/// fifty or below. The count is this test's own: its 51 stable slices
/// alone push the total above fifty, whatever else the host holds.
#[cfg(target_os = "linux")]
#[test]
fn real_iso_doctor_counts_pool_slices_above_fifty_and_clean_removes_orphans() {
    use std::process::Command;
    // The sweep tests' mutual exclusion (see the seat sweep test): the
    // planted leftovers are global sweep bait until this test removes
    // them, so no other sweeping test may run inside this window.
    let claim = wefton_testkit::shared_by_this_user("wefton-test-sweep-claim");
    let _sweep = wefton_host_state::run_locks::take_exclusive_waiting(
        &claim,
        "sweep-test",
        std::time::Duration::from_secs(120),
    )
    .expect("the sweep test lock");
    #[allow(unsafe_code)]
    // SAFETY: geteuid only reads the process credential.
    let uid = unsafe { libc::geteuid() };
    let runtime_dir = format!("/run/user/{uid}");
    let me = std::process::id();
    let units: Vec<String> = (0..51)
        .map(|i: u32| format!("wefton-pool-{:08x}{:08x}.slice", me, i))
        .collect();
    struct Revert {
        units: Vec<String>,
        runtime_dir: String,
    }
    impl Drop for Revert {
        fn drop(&mut self) {
            if self.units.is_empty() {
                return;
            }
            let mut stop = Command::new("/usr/bin/systemctl");
            stop.args(["--user", "stop"]);
            stop.args(&self.units);
            stop.env("XDG_RUNTIME_DIR", &self.runtime_dir);
            let _ = stop.output();
            let mut revert = Command::new("/usr/bin/systemctl");
            revert.args(["--user", "revert"]);
            revert.args(&self.units);
            revert.env("XDG_RUNTIME_DIR", &self.runtime_dir);
            let _ = revert.output();
        }
    }
    let mut _revert = Revert {
        units: units.clone(),
        runtime_dir: runtime_dir.clone(),
    };
    // The planted slices carry a Description naming their data folder.
    // The folder exists while the count is asserted, so no foreign sweep
    // can eat them (a slice whose folder is gone is global sweep bait);
    // it goes just before this test's own clean, which makes them the
    // crash leftovers the clean must remove. A slice without the
    // Description is counted but left alone.
    let gone = std::env::temp_dir().join(format!("slice-doctor-gone-{me}"));
    let _ = std::fs::remove_dir_all(&gone);
    std::fs::create_dir(&gone).expect("this test's own slice data folder");
    let describe = format!("Description=wefton pool slice for {}", gone.display());
    for unit in &units {
        // Set plus started: a bare set-property never activates, and the
        // unit list (what the doctor counts) hides never-active units.
        // Runtime only: nothing persistent may land on the host.
        let set = Command::new("/usr/bin/systemctl")
            .args([
                "--user",
                "set-property",
                "--runtime",
                unit,
                "CPUQuota=100%",
                &describe,
            ])
            .env("XDG_RUNTIME_DIR", &runtime_dir)
            .output();
        let started = Command::new("/usr/bin/systemctl")
            .args(["--user", "start", unit])
            .env("XDG_RUNTIME_DIR", &runtime_dir)
            .output();
        if !set.is_ok_and(|set| set.status.success())
            || !started.is_ok_and(|started| started.status.success())
        {
            eprintln!("SKIPPED: no systemd user manager for the count test");
            return;
        }
    }
    // One older slice without a Description: counted, but left alone.
    let older = format!("wefton-pool-{me:08x}ffffeeee.slice");
    let set = Command::new("/usr/bin/systemctl")
        .args([
            "--user",
            "set-property",
            "--runtime",
            &older,
            "CPUQuota=100%",
        ])
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .output();
    let started = Command::new("/usr/bin/systemctl")
        .args(["--user", "start", &older])
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .output();
    if !set.is_ok_and(|set| set.status.success())
        || !started.is_ok_and(|started| started.status.success())
    {
        eprintln!("SKIPPED: no systemd user manager for the count test");
        return;
    }
    _revert.units.push(older.clone());
    let data = tempfile::tempdir().unwrap();
    let value = run_doctor(data.path(), "en");
    let count = value
        .get("poolSlices")
        .and_then(|slices| slices.get("count"))
        .and_then(|count| count.as_u64())
        .unwrap_or(0);
    assert!(count >= 51, "above fifty the doctor counts them: {value}");
    for key in ["message", "message_zh_tw"] {
        assert!(
            value["poolSlices"][key]
                .as_str()
                .is_some_and(|text| !text.is_empty()),
            "the count speaks both languages: {value}"
        );
    }
    // This test's own slices become the crash leftovers now, just before
    // its own clean removes them: the window in which a foreign sweep
    // could take them first is one clean's list away.
    std::fs::remove_dir_all(&gone).expect("the orphan marker goes just before the clean");
    // Both spellings of the cleaning command remove the leftovers.
    for word in ["--clean", "clean"] {
        let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
            .arg("doctor")
            .arg(word)
            .arg("--data-dir")
            .arg(data.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "doctor {word}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let cleaned: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(
            cleaned["removed"].as_u64().unwrap_or(0) >= 1 || word == "clean",
            "the first spelling removes the leftovers: {cleaned}"
        );
    }
    for unit in &units {
        let show = Command::new("/usr/bin/systemctl")
            .args(["--user", "show", unit, "--property=ActiveState,DropInPaths"])
            .env("XDG_RUNTIME_DIR", &runtime_dir)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&show.stdout).into_owned();
        assert!(
            !text.contains("ActiveState=active") && !text.contains(".conf"),
            "no unit and no drop-in stays: {unit} {text}"
        );
    }
    // The older slice without a Description survived both cleans; only
    // this test's own unit goes now, back to unset.
    let show = Command::new("/usr/bin/systemctl")
        .args(["--user", "show", &older, "--property=ActiveState"])
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&show.stdout).contains("ActiveState=active"),
        "a slice without a Description is left alone"
    );
    for verb in ["stop", "revert"] {
        let _ = Command::new("/usr/bin/systemctl")
            .args(["--user", verb, &older])
            .env("XDG_RUNTIME_DIR", &runtime_dir)
            .output();
    }
}

#[cfg(target_os = "linux")]
#[test]
fn livesmall_doctor_explains_a_missing_program_without_a_login_hint() {
    let dir = tempfile::tempdir().unwrap();
    let empty_path = dir.path().join("empty-path");
    std::fs::create_dir(&empty_path).unwrap();
    std::fs::write(
        dir.path().join("context.json"),
        r#"{"answers":{"runtime":"openai.codex"}}"#,
    )
    .unwrap();
    let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(["doctor", "--no-canary", "--data-dir"])
        .arg(dir.path())
        .env("PATH", empty_path)
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let step = report["human_steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| {
            item["detail"]
                .as_str()
                .is_some_and(|detail| detail.starts_with("openai.codex:"))
        })
        .expect("Codex is selected");
    assert_eq!(step["code"], "runtime_binary_unavailable", "{step}");
    assert!(!step.to_string().contains("wefton login codex"), "{step}");
}
