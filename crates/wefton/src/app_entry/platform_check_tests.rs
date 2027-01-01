use super::*;
use std::os::unix::fs::PermissionsExt;

fn flow(steps: Vec<(&'static str, StepState)>) -> FlowReport {
    FlowReport {
        elapsed_ms: vec![0; steps.len()],
        steps,
    }
}

#[test]
fn open_data_dir_is_a_mode_fault_and_private_one_is_not() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(data_dir_faults(dir.path(), &[]).is_empty());
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
    let faults = data_dir_faults(dir.path(), &[]);
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].code, "data_dir_mode");
    assert!(faults[0].detail.contains("777"));
}

#[test]
fn refused_folder_terminal_names_the_real_folder() {
    // POINT0: `wefton setup --data-dir <dir>` from a terminal against a
    // too-open folder prints the repair with the real quoted path,
    // never the uncopyable `<data dir>` placeholder.
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    let shown = super::super::refused_folder_terminal("data_dir_mode", &path);
    let quoted = wefton_foundation::next_command::quote(&path);
    assert!(
        shown.contains(&format!("chmod 700 {quoted}")),
        "the repair names the real folder: {shown}"
    );
    assert!(!shown.contains("<data dir>"), "{shown}");
}

#[test]
fn data_dir_on_a_drive_is_a_drive_fault() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let drive = dir.path().join("mnt-d");
    std::fs::create_dir_all(drive.join("data")).unwrap();
    let data = drive.join("data");
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    let drives = [drive.clone()];
    assert!(data_dir_faults(&data, &[]).is_empty());
    let faults = data_dir_faults(&data, &drives);
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].code, "data_dir_windows_drive");
    let json = faults[0].to_json();
    assert!(
        json["fix"]["en"]
            .as_str()
            .unwrap()
            .contains("~/.local/share/wefton")
    );
    assert!(!json["fix"]["zh-TW"].as_str().unwrap().is_ascii());
    // A missing folder on a drive faults too: the drive spelling is
    // judged before the filesystem is touched.
    let missing = drive.join("wefton-missing-data");
    assert!(!missing.exists());
    let faults = data_dir_faults(&missing, &drives);
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].code, "data_dir_windows_drive");
    // Off the drive, no fault even with drives around.
    assert!(data_dir_faults(dir.path(), &drives).is_empty());
}

#[test]
fn failed_steps_become_faults_and_sign_in_becomes_a_human_step() {
    let steps = flow(vec![
        ("data_dir", StepState::AlreadyDone),
        ("sandbox", StepState::failed("disk full")),
        ("signin", StepState::failed("front status 3")),
        ("probe", StepState::failed("front did not finish")),
        ("models", StepState::NotRun),
    ]);
    let (faults, human) = flow_items(&steps, false);
    assert_eq!(
        faults.iter().map(|f| f.code).collect::<Vec<_>>(),
        ["sandbox_config_failed"]
    );
    assert_eq!(
        human.iter().map(|f| f.code).collect::<Vec<_>>(),
        ["vendor_sign_in"]
    );
    let (faults, human) = flow_items(&steps, true);
    assert!(faults.iter().any(|f| f.code == "runtime_copy_unverified"));
    assert!(human.is_empty());
}

#[test]
fn sign_in_missing_only_use_defaults_names_its_rerun() {
    // The admitted runtime that only misses --defaults names the
    // true cause and the complete rerun; the signed list is fine, so
    // the verification fault must not fire. Missing defaults are told
    // before anything about sign-in, signed in or not.
    let rerun = "wefton setup --runtime github.copilot --defaults --confirm";
    let steps = flow(vec![(
        "signin",
        StepState::Failed(
            SetupFault::UseDefaults {
                rerun: rerun.to_owned(),
            },
            "any words".to_owned(),
        ),
    )]);
    for signed_in in [false, true] {
        let (faults, human) = flow_items(&steps, signed_in);
        assert_eq!(faults.len(), 1, "signed_in={signed_in}");
        assert_eq!(faults[0].code, "setup_use_defaults_missing");
        assert_eq!(faults[0].detail, rerun);
        assert!(human.is_empty(), "signed_in={signed_in}");
    }
    let (faults, _) = flow_items(&steps, true);
    let json = faults[0].to_json();
    assert!(json["cause"]["en"].as_str().unwrap().contains("--defaults"));
    assert!(!json["cause"]["zh-TW"].as_str().unwrap().is_ascii());
    assert!(!json["fix"]["zh-TW"].as_str().unwrap().is_ascii());
    // POINT0 through the real `flow_items` output (whose detail is the
    // bare rerun, without any prefix): the machine report carries the
    // whole rerun and the terminal prints it as the next step.
    assert_eq!(
        json["repair"]["commands"],
        serde_json::json!([rerun]),
        "the report carries the flow rerun"
    );
    let lines = super::super::readiness::platform_next_lines(
        faults[0].code,
        &faults[0].detail,
        None,
        &wefton_cli::cli_output::Language::En,
        "wefton setup",
    );
    assert_eq!(lines[0], format!("Next: {rerun}"), "the terminal shows it");
}

#[test]
fn setup_sign_in_comes_only_from_the_runtime_being_set_up() {
    // A table over the shipped runtimes: setting up R with R unsigned
    // and every other vendor signed in never blames another vendor's
    // sign-in, and missing defaults name their rerun first.
    let ids = wefton_contracts::runtime_roles::RuntimeRoleTable::shipped().runtime_ids();
    assert!(!ids.is_empty(), "the shipped table names runtimes");
    for id in &ids {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let args = vec![format!("--runtime={id}")];
        // Every vendor except R is signed in: R's answer must not
        // depend on them.
        let others = |runtime: &str| runtime != id;
        let host = Host {
            red: &NoRedList,
            canary: None,
            signed_in: &others,
            wsl: WslStatus::plain_linux(),
            apparmor: AppArmorStatus::unrestricted(),
        };
        let failed = |detail: String| flow(vec![("signin", StepState::failed(detail))]);
        let report = for_setup_on(dir.path(), &failed("front status 3".into()), &args, &host);
        assert!(
            !report
                .faults
                .iter()
                .any(|fault| fault.code == "runtime_copy_unverified"),
            "{id}: an unsigned runtime is not blamed on its copy: {:?}",
            report
                .faults
                .iter()
                .map(|fault| fault.code)
                .collect::<Vec<_>>()
        );
        let rerun = format!("wefton setup --runtime {id} --defaults --confirm");
        let report = for_setup_on(
            dir.path(),
            &flow(vec![(
                "signin",
                StepState::Failed(
                    SetupFault::UseDefaults {
                        rerun: rerun.clone(),
                    },
                    "any words".to_owned(),
                ),
            )]),
            &args,
            &host,
        );
        let fault = report
            .faults
            .iter()
            .find(|fault| fault.code == "setup_use_defaults_missing")
            .unwrap_or_else(|| {
                panic!(
                    "{id}: missing defaults name their rerun: {:?}",
                    report
                        .faults
                        .iter()
                        .map(|fault| fault.code)
                        .collect::<Vec<_>>()
                )
            });
        assert_eq!(fault.detail, rerun, "{id}");
        // Only R is signed in: a sign-in step failure is its copy's fault.
        let only = |runtime: &str| runtime == id;
        let host = Host {
            red: &NoRedList,
            canary: None,
            signed_in: &only,
            wsl: WslStatus::plain_linux(),
            apparmor: AppArmorStatus::unrestricted(),
        };
        let report = for_setup_on(dir.path(), &failed("front status 3".into()), &args, &host);
        assert!(
            report
                .faults
                .iter()
                .any(|fault| fault.code == "runtime_copy_unverified"),
            "{id}: a signed-in runtime blames its copy: {:?}",
            report
                .faults
                .iter()
                .map(|fault| fault.code)
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn setup_with_two_chosen_needs_both_signed_in() {
    // A table over two runtimes chosen NOW: with one of them signed
    // in, a sign-in failure is still a human step, never the copy's
    // fault — one signed runtime never vouches for another. Only
    // when both are signed in is the copy blamed.
    let ids = ["openai.codex", "xai.grok", "meta.muse"];
    let failed = |detail: String| flow(vec![("signin", StepState::failed(detail))]);
    for (n, [a, b]) in [[ids[0], ids[1]], [ids[1], ids[2]], [ids[0], ids[2]]]
        .into_iter()
        .enumerate()
    {
        for signed in [a, b] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
            let args = vec![
                format!("--runtime={a}"),
                format!("--runtime={b}"),
                "--runtime-binary=fixture".into(),
            ];
            let host = Host {
                red: &NoRedList,
                canary: None,
                signed_in: &|runtime: &str| runtime == signed,
                wsl: WslStatus::plain_linux(),
                apparmor: AppArmorStatus::unrestricted(),
            };
            let report = for_setup_on(dir.path(), &failed("front status 3".into()), &args, &host);
            let codes: Vec<_> = report.faults.iter().map(|fault| fault.code).collect();
            assert!(
                !codes.contains(&"runtime_copy_unverified"),
                "pair {n} ({a}, {b}) signed {signed}: an unsigned chosen runtime is not blamed on its copy: {codes:?}",
            );
            assert!(
                report
                    .human_steps
                    .iter()
                    .any(|step| step.code == "vendor_sign_in"),
                "pair {n} ({a}, {b}) signed {signed}: the missing sign-in is a human step: {:?}",
                report
                    .human_steps
                    .iter()
                    .map(|step| step.code)
                    .collect::<Vec<_>>(),
            );
        }
        // Both signed in: the copy is blamed, as with one runtime.
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let args = vec![
            format!("--runtime={a}"),
            format!("--runtime={b}"),
            "--runtime-binary=fixture".into(),
        ];
        let host = Host {
            red: &NoRedList,
            canary: None,
            signed_in: &|_: &str| true,
            wsl: WslStatus::plain_linux(),
            apparmor: AppArmorStatus::unrestricted(),
        };
        let report = for_setup_on(dir.path(), &failed("front status 3".into()), &args, &host);
        assert!(
            report
                .faults
                .iter()
                .any(|fault| fault.code == "runtime_copy_unverified"),
            "pair {n} ({a}, {b}): two signed-in runtimes blame the copy: {:?}",
            report
                .faults
                .iter()
                .map(|fault| fault.code)
                .collect::<Vec<_>>(),
        );
    }
}

#[test]
fn setup_ignores_committed_context_from_a_previous_setup() {
    // A previous setup's committed answers never choose for the
    // current one: old signed-in Codex in context.json plus newly
    // chosen unsigned Grok still reports Grok's sign-in as a human
    // step, never as the copy's fault, and never lists Codex.
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(
        dir.path().join("context.json"),
        "{\"answers\":{\"runtime\":\"openai.codex\",\"loginRuntimes\":[\"openai.codex\"]}}",
    )
    .unwrap();
    let args = vec![
        "--runtime=xai.grok".to_string(),
        "--runtime-binary=fixture".into(),
    ];
    let host = Host {
        red: &NoRedList,
        canary: None,
        signed_in: &|runtime: &str| runtime == "openai.codex",
        wsl: WslStatus::plain_linux(),
        apparmor: AppArmorStatus::unrestricted(),
    };
    let failed = |detail: String| flow(vec![("signin", StepState::failed(detail))]);
    let report = for_setup_on(dir.path(), &failed("front status 3".into()), &args, &host);
    assert!(
        !report
            .faults
            .iter()
            .any(|fault| fault.code == "runtime_copy_unverified"),
        "committed Codex never vouches for Grok: {:?}",
        report
            .faults
            .iter()
            .map(|fault| fault.code)
            .collect::<Vec<_>>()
    );
    assert!(
        report
            .human_steps
            .iter()
            .any(|step| step.code == "vendor_sign_in" && step.detail.contains("xai.grok")),
        "Grok's missing sign-in is a human step: {:?}",
        report
            .human_steps
            .iter()
            .map(|step| &step.detail)
            .collect::<Vec<_>>(),
    );
    assert!(
        !report
            .human_steps
            .iter()
            .any(|step| step.detail.contains("openai.codex")),
        "Codex was not chosen now: {:?}",
        report
            .human_steps
            .iter()
            .map(|step| &step.detail)
            .collect::<Vec<_>>(),
    );
}

#[test]
fn signin_missing_answers_are_a_human_step_not_a_fault() {
    let steps = flow(vec![(
        "signin",
        StepState::Failed(SetupFault::Answers, "missing: useDefaults".into()),
    )]);
    let (faults, human) = flow_items(&steps, true);
    assert!(
        faults.is_empty(),
        "missing answers are not a verification failure: {faults:?}"
    );
    assert_eq!(
        human.iter().map(|item| item.code).collect::<Vec<_>>(),
        ["vendor_sign_in"]
    );
    assert!(
        human[0].detail.contains("useDefaults"),
        "the human step carries what is missing: {}",
        human[0].detail
    );
}

struct NoRedList;
impl RedList for NoRedList {
    fn red_paths(
        &self,
        _: &Path,
    ) -> Result<
        Vec<wefton_isolation_backends::linux_exec::HostMask>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(Vec::new())
    }
}

#[test]
fn missing_bwrap_and_open_data_dir_land_in_one_report() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
    let config = CanaryConfig {
        path_var: Some("/nonexistent-bin".into()),
        connect: "127.0.0.1:9".into(),
        deadline: std::time::Duration::from_secs(1),
        plant_write_fault: false,
    };
    let report = assemble(
        dir.path(),
        None,
        &NoRedList,
        Some(&config),
        true,
        WslStatus::plain_linux(),
    );
    let codes: Vec<_> = report.faults.iter().map(|f| f.code).collect();
    assert_eq!(codes, ["data_dir_mode", "bwrap_missing"]);
    let json = report.faults[1].to_json();
    assert!(
        json["fix"]["zh-TW"]
            .as_str()
            .unwrap()
            .contains("bubblewrap")
    );
    assert!(!report.ok());
}

#[test]
fn selected_runtime_missing_binary_reports_install_and_binary_hint() {
    let selected = vec!["openai.codex".to_owned()];
    let steps = runtime_human_steps(&selected, &[], |_| false, |_| false);
    assert_eq!(steps.len(), 1);
    assert!(steps[0].detail.contains("openai.codex"));
    assert!(
        steps[0]
            .detail
            .contains("wefton setup fetch --runtime openai.codex")
    );
    assert!(!steps[0].detail.contains('<') && !steps[0].detail.contains('>'));
    assert_eq!(steps[0].code, "runtime_binary_unavailable");
    assert!(!steps[0].detail.contains("wefton login codex"));
}

#[test]
fn selected_copilot_runtime_uses_its_login_hint() {
    let selected = vec!["github.copilot".to_owned()];
    let steps = runtime_human_steps(&selected, &[], |_| true, |_| false);
    assert_eq!(steps.len(), 1);
    assert!(steps[0].detail.contains("wefton login copilot"));
    assert!(steps[0].detail.contains("config.json"));
    assert!(!steps[0].detail.contains("--runtime-binary"));
}

#[test]
fn selected_signed_in_runtime_has_no_human_step() {
    let selected = vec!["openai.codex".to_owned()];
    let args = ["--runtime-binary".to_owned(), "codex".to_owned()];
    let steps = runtime_human_steps(
        &selected,
        &args,
        |id| id == "openai.codex",
        |runtime| runtime == "openai.codex",
    );
    assert!(steps.is_empty());
}

#[test]
fn unselected_runtime_steps_are_silent() {
    assert!(runtime_human_steps(&[], &[], |_| panic!(), |_| panic!()).is_empty());
}

#[test]
fn retired_cursor_is_never_probed_even_when_selected() {
    let selected = vec!["cursor.cursor".to_owned()];
    let steps = runtime_human_steps(&selected, &[], |_| false, |_| false);
    assert!(
        steps.is_empty(),
        "explicitly selecting the retired runtime probes nothing"
    );
}

#[test]
fn unknown_selected_runtime_probes_nothing() {
    let selected = vec!["example.unknown".to_owned()];
    let steps = runtime_human_steps(&selected, &[], |_| false, |_| false);
    assert!(steps.is_empty());
}

#[test]
fn only_selected_runtimes_are_probed() {
    let selected = vec!["openai.codex".to_owned(), "github.copilot".to_owned()];
    let steps = runtime_human_steps(
        &selected,
        &[],
        |id| id == "openai.codex",
        |runtime| runtime == "openai.codex",
    );
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].code, "runtime_binary_unavailable");
    assert!(
        steps[0].detail.contains("github.copilot"),
        "only the missing selected runtime is listed: {}",
        steps[0].detail
    );
}

fn selected_of(data_dir: &std::path::Path, words: &[&str]) -> Vec<String> {
    let args: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
    selected_runtime_ids(data_dir, &args)
}

#[test]
fn selection_prefers_cli_then_answers_then_committed_context() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    let answers = root.path().join("answers.json");
    std::fs::write(
        &answers,
        br#"{"runtime":"xai.grok","loginRuntimes":["meta.muse","xai.grok"]}"#,
    )
    .unwrap();
    std::fs::write(
        data.join("context.json"),
        "{\"answers\":{\"runtime\":\"pi.pi\",\"loginRuntimes\":[\"github.copilot\"]}}",
    )
    .unwrap();
    let answers_arg = format!("--answers-file={}", answers.display());
    let args: &[&str] = &[
        "--runtime",
        "openai.codex",
        "--runtime=github.copilot",
        "--runtime",
        "openai.codex",
    ];
    let mut words: Vec<&str> = args.to_vec();
    words.push(&answers_arg);
    assert_eq!(
        selected_of(&data, &words),
        vec![
            "openai.codex".to_owned(),
            "github.copilot".to_owned(),
            "xai.grok".to_owned(),
            "meta.muse".to_owned(),
            "pi.pi".to_owned(),
        ]
    );
}

#[test]
fn selection_keeps_retired_and_unknown_ids_for_the_probe_to_skip() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir(&data).unwrap();
    assert_eq!(
        selected_of(
            &data,
            &["--runtime=cursor.cursor", "--runtime", "example.unknown"]
        ),
        vec!["cursor.cursor".to_owned(), "example.unknown".to_owned()]
    );
    assert!(
        selected_of(&data, &[]).is_empty(),
        "missing answers and context select nothing"
    );
    let broken = root.path().join("broken.json");
    std::fs::write(&broken, b"{not json").unwrap();
    let arg = format!("--answers-file={}", broken.display());
    assert!(
        selected_of(&data, &[&arg]).is_empty(),
        "an unreadable answers file selects nothing"
    );
}

#[test]
fn lnx_d47_muse_sign_in_step_is_bilingual_and_names_muse() {
    let steps = runtime_human_steps(
        &["meta.muse".into()],
        &["--runtime=meta.muse".into()],
        |_| true,
        |_| false,
    );
    assert_eq!(steps.len(), 1);
    let step = &steps[0];
    assert_eq!(step.code, "vendor_sign_in");
    assert!(
        step.detail.starts_with("meta.muse:"),
        "names Muse: {}",
        step.detail
    );
    assert!(
        step.detail.contains("wefton login muse"),
        "carries the login hint: {}",
        step.detail
    );
    let json = step.to_json();
    for key in ["cause", "fix"] {
        let en = json[key]["en"].as_str().unwrap_or_default();
        let zh = json[key]["zh-TW"].as_str().unwrap_or_default();
        assert!(!en.is_empty() && !zh.is_empty(), "{key}: {json}");
        assert!(!zh.is_ascii(), "{key}: {json}");
    }
}

#[test]
fn wsl_items_refuse_v1_step_systemd_off_and_step_low_memory() {
    use wefton_isolation_backends::wsl::WslVersion::{V1, V2};
    let codes = |items: &[faults::Item]| items.iter().map(|item| item.code).collect::<Vec<_>>();
    // Plain Linux: nothing.
    let (faults, human) = wsl_items(&WslStatus {
        version: None,
        systemd: true,
        memory_mib: Some(16384),
        distro: false,
    });
    assert!(faults.is_empty() && human.is_empty());
    // Healthy WSL2: nothing.
    let (faults, human) = wsl_items(&WslStatus {
        version: Some(V2),
        systemd: true,
        memory_mib: Some(16384),
        distro: true,
    });
    assert!(faults.is_empty() && human.is_empty());
    // WSL1 is refused, whatever else holds.
    let (faults, _) = wsl_items(&WslStatus {
        version: Some(V1),
        systemd: false,
        memory_mib: Some(1024),
        distro: true,
    });
    assert_eq!(codes(&faults), ["wsl1_unsupported"]);
    let json = faults[0].to_json();
    assert!(
        json["fix"]["en"]
            .as_str()
            .unwrap()
            .contains("wsl.exe --set-version")
    );
    assert!(!json["fix"]["zh-TW"].as_str().unwrap().is_ascii());
    // WSL2 without systemd earns a step, not a fault: launches refuse
    // without a scope exactly as on plain Linux, so the report only
    // shows the weaker state.
    let (faults, human) = wsl_items(&WslStatus {
        version: Some(V2),
        systemd: false,
        memory_mib: Some(16384),
        distro: true,
    });
    assert!(faults.is_empty());
    assert_eq!(codes(&human), ["wsl_systemd_off"]);
    let json = human[0].to_json();
    assert!(
        json["fix"]["en"]
            .as_str()
            .unwrap()
            .contains("/etc/wsl.conf")
    );
    assert!(!json["fix"]["zh-TW"].as_str().unwrap().is_ascii());
    // A small WSL2 distro earns a memory step, not a fault.
    let (faults, human) = wsl_items(&WslStatus {
        version: Some(V2),
        systemd: true,
        memory_mib: Some(4096),
        distro: true,
    });
    assert!(faults.is_empty());
    assert_eq!(codes(&human), ["wsl_memory_low"]);
    let json = human[0].to_json();
    assert!(json["fix"]["en"].as_str().unwrap().contains("memory=8GB"));
    assert!(json["detail"].as_str().unwrap().contains("4096"));
    // Unknown memory never faults.
    let (faults, human) = wsl_items(&WslStatus {
        version: Some(V2),
        systemd: true,
        memory_mib: None,
        distro: true,
    });
    assert!(faults.is_empty() && human.is_empty());
    // A container under the WSL kernel (no distro signals): no items
    // even without systemd and with low memory, so the suite's exact
    // step and fault assertions hold on every host.
    let (faults, human) = wsl_items(&WslStatus {
        version: Some(V2),
        systemd: false,
        memory_mib: Some(1024),
        distro: false,
    });
    assert!(faults.is_empty() && human.is_empty());
    // WSL1 is refused even without distro signals: a real WSL1
    // distro with automount and interop off has none, and a container
    // under the WSL kernel never reports V1.
    let (faults, human) = wsl_items(&WslStatus {
        version: Some(V1),
        systemd: false,
        memory_mib: Some(1024),
        distro: false,
    });
    assert_eq!(codes(&faults), ["wsl1_unsupported"]);
    assert!(human.is_empty());
}

#[test]
fn wsl_json_names_version_systemd_and_memory() {
    use wefton_isolation_backends::wsl::WslVersion::V2;
    let json = WslStatus {
        version: Some(V2),
        systemd: true,
        memory_mib: Some(16384),
        distro: true,
    }
    .json();
    assert_eq!(json["detected"], true);
    assert_eq!(json["version"], 2);
    assert_eq!(json["systemd"], true);
    assert_eq!(json["memoryMiB"], 16384);
    let json = WslStatus {
        version: None,
        systemd: false,
        memory_mib: None,
        distro: false,
    }
    .json();
    assert_eq!(json["detected"], false);
    assert!(json["version"].is_null());
}

#[test]
fn agy_aliases_do_not_infer_a_missing_login_from_an_unchecked_file() {
    let root = tempfile::tempdir().unwrap();
    let selected = selected_of(root.path(), &["--runtime=agy", "--runtime=community.agy"]);
    assert_eq!(selected, ["google.agy"]);
    let steps = runtime_human_steps(
        &selected,
        &["--runtime-binary".into(), "antigravity".into()],
        |_| false,
        |_| false,
    );
    assert!(steps.is_empty(), "{steps:?}");
}

#[test]
fn signin_failure_bucket_does_not_depend_on_which_runtime_is_signed_in() {
    let dir = tempfile::tempdir().unwrap();
    let failed = || {
        flow(vec![(
            "signin",
            StepState::failed("sign-in front status 2"),
        )])
    };
    let bucket = |signed: &str| {
        let host = Host {
            red: &NoRedList,
            canary: None,
            signed_in: &|id| id == signed,
            wsl: WslStatus {
                version: None,
                systemd: true,
                memory_mib: Some(16384),
                distro: false,
            },
            apparmor: AppArmorStatus::unrestricted(),
        };
        for_setup_on(dir.path(), &failed(), &[], &host)
    };
    for signed in ["openai.codex", "meta.muse", "xai.grok"] {
        let report = bucket(signed);
        assert!(
            report
                .faults
                .iter()
                .any(|fault| fault.code == "runtime_copy_unverified"),
            "a {signed}-only sign-in failure buckets like a codex one: {:?}",
            report
                .faults
                .iter()
                .map(|fault| fault.code)
                .collect::<Vec<_>>()
        );
    }
    let host = Host {
        red: &NoRedList,
        canary: None,
        signed_in: &|_| false,
        wsl: WslStatus {
            version: None,
            systemd: true,
            memory_mib: Some(16384),
            distro: false,
        },
        apparmor: AppArmorStatus::unrestricted(),
    };
    let report = for_setup_on(dir.path(), &failed(), &[], &host);
    assert!(
        report
            .human_steps
            .iter()
            .any(|step| step.code == "vendor_sign_in"),
        "with no sign-in the failure stays a human step: {:?}",
        report
            .human_steps
            .iter()
            .map(|step| step.code)
            .collect::<Vec<_>>()
    );
}

#[test]
fn unregistered_tool_needs_a_download_even_with_sign_in() {
    let steps = runtime_human_steps(&["openai.codex".to_string()], &[], |_| false, |_| true);
    assert_eq!(steps[0].code, "runtime_binary_unavailable");
    assert!(steps[0].detail.contains("60 to 565 MB"));
    let dir = tempfile::tempdir().unwrap();
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: dir.path().join("folder\n"),
        data_source: "pointer".into(),
        actor: None,
        project: None,
        json_output: true,
        platform: "linux".into(),
    };
    let host = Host {
        red: &NoRedList,
        canary: None,
        signed_in: &|_| false,
        wsl: WslStatus::plain_linux(),
        apparmor: AppArmorStatus::unrestricted(),
    };
    let mut report = for_doctor_on(dir.path(), &host);
    report.human_steps = steps;
    let fields = report.json_fields_for("wefton setup", &context, |_| None);
    let (_, rows) = fields
        .iter()
        .find(|(key, _)| *key == "human_steps")
        .unwrap();
    assert!(
        rows[0]["fix"]["zh-TW"]
            .as_str()
            .unwrap()
            .contains("請重新命名")
    );
    assert!(!rows[0].to_string().contains("wefton setup"));
}

#[test]
fn health_uses_last_acp_open_without_probing_a_vendor() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host {
        red: &NoRedList,
        canary: None,
        signed_in: &|_| panic!("ACP health must not launch a login probe"),
        wsl: WslStatus {
            version: None,
            systemd: true,
            memory_mib: Some(16384),
            distro: false,
        },
        apparmor: AppArmorStatus::unrestricted(),
    };
    for id in ["github.copilot", "google.agy"] {
        let args = [format!("--runtime={id}"), "--runtime-binary=fixture".into()];
        let steps = || {
            selected_human_steps(dir.path(), &args, &host, &selected_runtime_ids_now(&args))
                .unwrap()
        };
        let first = steps();
        assert_eq!(first.len(), 1);
        assert!(
            first[0].detail.contains("unknown before first ACP open"),
            "{first:?}"
        );
    }
}

#[test]
fn setup_and_doctor_keep_unconfirmed_apparmor_findings_advisory() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let missing_profile = Host {
        red: &NoRedList,
        canary: None,
        signed_in: &|_| true,
        wsl: WslStatus::plain_linux(),
        apparmor: AppArmorStatus {
            restrict_userns: true,
            bwrap_profile_present: false,
            bwrap_path: Some(std::path::PathBuf::from("/usr/local/bin/bwrap")),
        },
    };
    let missing_data = dir.path().join("not-set-up");
    let before_setup = for_doctor_on(&missing_data, &missing_profile);
    assert!(before_setup.ok());
    assert!(before_setup.human_steps.is_empty());
    assert!(before_setup.namespace_advisory.is_none());
    assert!(!missing_data.exists());

    let report = for_doctor_on(dir.path(), &missing_profile);
    let canary = CanaryConfig {
        path_var: None,
        connect: "127.0.0.1:1".into(),
        deadline: std::time::Duration::from_secs(1),
        plant_write_fault: false,
    };
    let setup_host = Host {
        canary: Some(&canary),
        ..missing_profile
    };
    let setup = for_setup_on(dir.path(), &flow(vec![]), &[], &setup_host);
    assert!(setup.human_steps.is_empty());
    assert!(report.human_steps.is_empty());
    assert!(report.ok());
    let advisory = |report: &PlatformReport| {
        report
            .json_fields()
            .into_iter()
            .find(|(key, _)| *key == "platform_advisories")
            .expect("publish the AppArmor advisory")
            .1
    };
    assert_eq!(advisory(&setup), advisory(&report));
    let json = &advisory(&report)[0];
    assert_eq!(json["code"], "sandbox_apparmor_profile_missing");
    let fix_en = json["fix"]["en"].as_str().unwrap();
    assert!(
        fix_en.contains("profile bwrap /usr/local/bin/bwrap flags=(unconfined)"),
        "{fix_en}"
    );
    assert!(
        fix_en.contains("sudo apparmor_parser -r /etc/apparmor.d/bwrap"),
        "{fix_en}"
    );
    assert!(
        !fix_en.contains("apparmor_restrict_unprivileged_userns=0"),
        "{fix_en}"
    );

    let with_profile = Host {
        red: &NoRedList,
        canary: None,
        signed_in: &|_| true,
        wsl: WslStatus::plain_linux(),
        apparmor: AppArmorStatus {
            restrict_userns: true,
            bwrap_profile_present: true,
            bwrap_path: Some(std::path::PathBuf::from("/usr/local/bin/bwrap")),
        },
    };
    let report = for_doctor_on(dir.path(), &with_profile);
    assert!(report.namespace_advisory.is_none());
}

#[test]
fn hard_zero_core_limit_is_a_doctor_advisory_and_nothing_else_is() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let fresh = || {
        assemble(
            dir.path(),
            None,
            &NoRedList,
            None,
            true,
            WslStatus::plain_linux(),
        )
    };
    // Hard 0: the advisory names the guard that stays off, with its own
    // text in both languages, and changes no fault, step or readiness.
    let mut report = fresh();
    report_core_dump_advisory(&mut report, Some(0));
    let json: std::collections::BTreeMap<_, _> = report.json_fields().into_iter().collect();
    let advisories = json
        .get("platform_advisories")
        .expect("a hard 0 publishes the core-dump advisory")
        .as_array()
        .unwrap();
    assert_eq!(advisories.len(), 1);
    assert_eq!(advisories[0]["code"], "sandbox_core_dump_guard_off");
    assert_eq!(advisories[0]["detail"], "host hard core limit is 0");
    for lang in ["en", "zh-TW"] {
        for key in ["cause", "fix"] {
            let line = advisories[0][key][lang].as_str().unwrap();
            assert!(
                !line.is_empty() && line != "Unknown platform fault.",
                "{key}/{lang}: {line}"
            );
        }
    }
    assert!(report.faults.is_empty());
    assert!(report.human_steps.is_empty());
    assert!(report.ok());
    // Any other limit, or an unreadable one, leaves the report alone.
    for hard in [None, Some(1), Some(u64::MAX)] {
        let mut report = fresh();
        report_core_dump_advisory(&mut report, hard);
        assert!(report.core_dump_advisory.is_none());
        assert!(
            report
                .json_fields()
                .into_iter()
                .all(|(key, _)| key != "platform_advisories"),
            "{hard:?} publishes no advisory"
        );
    }
}

#[test]
fn platform_canary_namespace_denial_is_one_fault_row() {
    // One row for each cause: a live denial is already a fault with
    // its own repair, never copied to the human steps (which doubled
    // the row and the count).
    let dir = tempfile::tempdir().unwrap();
    // The temp dir's own open mode would file a second fault; the
    // test is about the denial row alone.
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut report = assemble(
        dir.path(),
        None,
        &NoRedList,
        None,
        true,
        WslStatus::plain_linux(),
    );
    report.canary.skipped = false;
    let denial = Item::new(
        "sandbox_namespace_denied",
        "bwrap=/usr/bin/bwrap; no permissions to create a user namespace",
    );
    // As assemble files it: the canary fault is a report fault.
    report.faults.push(denial.clone());
    report.canary.faults.push(denial);
    let missing_profile = AppArmorStatus {
        restrict_userns: true,
        bwrap_profile_present: false,
        bwrap_path: None,
    };
    report_namespace_finding(&mut report, dir.path(), &missing_profile);
    assert!(report.human_steps.is_empty());
    assert!(report.namespace_advisory.is_none());
    let shown = faults::human_checks(
        &report.faults,
        &report.human_steps,
        &wefton_cli::cli_output::Language::En,
    );
    assert_eq!(
        shown.lines().filter(|line| line.starts_with("- ")).count(),
        1,
        "the cause shows once: {shown}"
    );
    assert!(shown.contains("1 problem"), "{shown}");
}

#[cfg(target_os = "linux")]
#[test]
fn stale_check_dirs_of_dead_makers_go_and_live_ones_stay() {
    use std::os::unix::fs::DirBuilderExt;
    let base = tempfile::tempdir().unwrap();
    let dead = base.path().join("wefton-check-11");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&dead)
        .unwrap();
    // A live maker's folder stays, even empty.
    let live = base.path().join("wefton-check-22");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&live)
        .unwrap();
    // A dead maker's non-empty folder stays (a reused pid may hold files).
    let full = base.path().join("wefton-check-33");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&full)
        .unwrap();
    std::fs::write(full.join("probe"), b"x").unwrap();
    // Wrong names, wrong kinds, wrong mode, pid 1: all stay.
    let odd = base.path().join("wefton-check-x");
    std::fs::create_dir(&odd).unwrap();
    let file = base.path().join("wefton-check-44");
    std::fs::write(&file, b"x").unwrap();
    let wide = base.path().join("wefton-check-55");
    std::fs::DirBuilder::new()
        .mode(0o755)
        .create(&wide)
        .unwrap();
    let one = base.path().join("wefton-check-1");
    std::fs::DirBuilder::new().mode(0o700).create(&one).unwrap();
    sweep_stale_check_dirs_in(base.path(), &|pid| pid == 22);
    assert!(!dead.exists(), "a dead maker's empty folder goes");
    for kept in [&live, &full, &odd, &file, &wide, &one] {
        assert!(kept.exists(), "kept: {}", kept.display());
    }
}

#[test]
fn canary_cpu_warning_is_said_once_on_the_terminal() {
    // A working run that gave up its CPU share says so once on the
    // terminal; a failed scope shows its own fault instead of the
    // warning.
    use wefton_cli::cli_output::Language;
    let dir = tempfile::tempdir().unwrap();
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: dir.path().to_path_buf(),
        data_source: String::new(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let report = |faults: Vec<Item>, warning: Option<&'static str>| PlatformReport {
        faults,
        human_steps: Vec::new(),
        namespace_advisory: None,
        core_dump_advisory: None,
        canary: super::canary::CanaryResult {
            skipped: false,
            faults: Vec::new(),
            checks: Vec::new(),
            ran: true,
            elapsed_ms: 0,
            cgroup_warning: warning,
        },
        runtime_list: None,
        wsl: WslStatus {
            version: None,
            systemd: true,
            memory_mib: None,
            distro: false,
        },
    };
    let warning = super::canary::render_cgroup_warning(Some(
        wefton_isolation_backends::bwrap_launch::CPU_SHARE_DEGRADED,
    ))
    .expect("the marker renders");
    let found =
        crate::app_entry::readiness::checked(&context, &report(Vec::new(), Some(warning)), None);
    let screen = found.screen(&Language::En);
    assert_eq!(
        screen.matches(warning).count(),
        1,
        "the warning is said once: {screen}"
    );
    assert!(
        !screen.contains(wefton_isolation_backends::bwrap_launch::CPU_SHARE_WARNING_ZH),
        "only the person's language is said: {screen}"
    );
    let found = crate::app_entry::readiness::checked(
        &context,
        &report(
            vec![Item::new("sandbox_user_scope_unavailable", "probe")],
            Some("warning: no scope at all"),
        ),
        None,
    );
    let screen = found.screen(&Language::En);
    assert!(
        !screen.contains("warning: no scope at all"),
        "a failed scope shows its fault, not the warning: {screen}"
    );
    assert!(
        screen.contains("the systemd user scope is unavailable"),
        "the fault has its own cause: {screen}"
    );
}

#[test]
fn sandbox_bwrap_missing_maps_to_bwrap_missing() {
    // Without bubblewrap setup names it as doctor does, not as a
    // failed sandbox write.
    let steps = flow(vec![(
        "sandbox",
        StepState::Failed(SetupFault::BwrapMissing, "PATH has no bwrap".to_owned()),
    )]);
    let (faults, human) = flow_items(&steps, false);
    assert_eq!(
        faults.iter().map(|f| f.code).collect::<Vec<_>>(),
        ["bwrap_missing"]
    );
    assert!(human.is_empty());
    let json = faults[0].to_json();
    assert!(
        json["cause"]["en"]
            .as_str()
            .unwrap()
            .contains("bubblewrap (bwrap) is not on PATH")
    );
}

#[test]
fn setup_and_doctor_ubuntu_packages_are_one_advisory() {
    let tools = tempfile::tempdir().unwrap();
    let path = tools.path().as_os_str();
    let command = "sudo apt update && sudo apt install git curl bubblewrap xvfb xauth dbus-daemon x11-apps at-spi2-core";
    assert_eq!(ubuntu_install(), command);
    for name in ["git", "curl", "bwrap"] {
        std::os::unix::fs::symlink("/bin/true", tools.path().join(name)).unwrap();
    }
    let installed = wefton_desktop::packages::missing_with(|_| true);
    let absent = wefton_desktop::packages::missing_with(|_| false);
    assert!(!packages_missing(path, &installed));
    assert!(packages_missing(path, &absent));
    let screen = format!("Ready.\nUbuntu: {command}");
    assert_eq!(
        render_with_packages(json!({"ready":true}), Some(screen.clone()), &absent),
        screen
    );
    for name in ["git", "curl", "bwrap"] {
        let file = tools.path().join(name);
        std::fs::remove_file(&file).unwrap();
        assert!(packages_missing(path, &[]), "{name}");
        std::os::unix::fs::symlink("/bin/true", file).unwrap();
    }
    for package in wefton_desktop::packages::missing_with(|_| false) {
        assert!(packages_missing(path, &[package]));
        let ready = json!({"ok":true,"ready":true});
        let output = render_with_packages(ready.clone(), None, &[package]);
        let report: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(report["ubuntuInstall"], command);
        assert_eq!(report["ok"], true);
        assert_eq!(report["ready"], true);
        let screen = render_with_packages(ready, Some("Ready.".into()), &[package]);
        assert_eq!(screen, format!("Ready.\nUbuntu: {command}"));
    }
}

#[test]
fn gitold_setup_and_doctor_print_the_ubuntu_repair_as_next() {
    use super::super::readiness::{Need, checked};
    use wefton_cli::cli_output::Language;
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: dir.path().into(),
        data_source: "flag".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let host = Host {
        red: &NoRedList,
        canary: None,
        signed_in: &|_| true,
        wsl: WslStatus::plain_linux(),
        apparmor: AppArmorStatus::unrestricted(),
    };
    let setup = for_setup_on(dir.path(), &flow(vec![]), &[], &host);
    let doctor = for_doctor_on(dir.path(), &host);
    let command =
        "sudo add-apt-repository ppa:git-core/ppa && sudo apt update && sudo apt install -y git";
    for (mut report, observed) in [(setup, Some(Need::Ready)), (doctor, None)] {
        report
            .faults
            .push(Item::new("shell_git_too_old", "too_old: found 2.34.1"));
        let answer = checked(&context, &report, observed);
        for (lang, prefix, changes) in [
            (
                Language::En,
                "Next: ",
                "This adds the Git maintainers' package source to this computer and updates Git; nothing else is changed.",
            ),
            (
                Language::ZhTw,
                "下一步：",
                "此指令會加入 Git 維護者的套件來源並更新 Git，不會更動其他項目。",
            ),
        ] {
            let text = answer.screen_with_detail(&report.faults, &lang);
            let next: Vec<_> = text
                .lines()
                .filter_map(|line| line.strip_prefix(prefix))
                .collect();
            assert_eq!(next, [command], "{text}");
            assert!(text.lines().any(|line| line.ends_with(changes)), "{text}");
        }
    }
}
