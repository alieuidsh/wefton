use std::{path::Path, process::Command};
use wefton_contracts::platform_policy_records::*;
use wefton_contracts::platform_records::PlatformScope;

#[rustfmt::skip]
fn scope() -> PlatformScope { PlatformScope { os: "linux".to_string(), user_identity: "user-fixture".to_string(), data_dir_identity: "data-fixture".to_string(), project_id: Some("project-fixture".to_string()), } }

#[rustfmt::skip]
fn policy(approved_root_identities: Vec<String>) -> EffectivePolicy { EffectivePolicy { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), actor_ref: "actor-fixture".to_string(), authorization_revision: 1, policy_revision: 1, role: "worker".to_string(), work_access: "ro".to_string(), approved_root_identities, reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity: "state-fixture".to_string(), version_evidence: None, sign_in_store_access_ref: "sign-in-fixture".to_string(), install_identity: "install-fixture".to_string(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode: NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None, }, effective_limits: std::collections::BTreeMap::new(), stop_intent_revision: 0, } }

#[test]
#[ignore = "requires a host with working /usr/bin/bwrap"]
#[rustfmt::skip]
fn real_iso_host_view_read_only_and_masked() {
    use wefton_isolation_rules::mount_plan::HostMaskInputs;
    let view = wefton_testkit::InView::new();
    let root = view.path().to_owned();
    let home = root.join("home");
    let workspace = root.join("workspace");
    let data = root.join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(home.join(".codex/auth.json"), "made-up-mask-secret").unwrap();
    let homes = vec![home.to_str().unwrap().to_string()];
    let host = HostMaskInputs { user_homes: &homes, data_dir: data.to_str().unwrap(), login_dirs: &[], host_login_dir: None };
    let output = {
        let planned = super::n01_process::plan_host_masks(&policy(vec![workspace.to_str().unwrap().into()]), &host, &[]).unwrap();
        let masks: Vec<_> = planned.iter().filter_map(|m| m.host_view_entry(m.path.to_str()?)).chain([view.shown()]).collect();
        let mounts = wefton_isolation_backends::bwrap_launch::scoped_mounts(&workspace, Some(wefton_isolation_backends::bwrap_launch::HostView::new(&masks, None, &data)), &std::env::current_exe().unwrap(), true, &[], Path::new("/work")).unwrap();
        Command::new("/usr/bin/bwrap").args(mounts).args(["--clearenv", "--chdir", "/work", "--", "/bin/sh", "-eu", "-c", &view.script("test ! -e /host/etc; if (echo x > /host/new) 2>/dev/null; then exit 1; fi; if test -r \"/host$1/.codex/auth.json\"; then exit 2; fi"), "check"]).arg(&home).output().unwrap()
    };
    let output = wefton_testkit::started(wefton_testkit::output_streams, output);
    assert!(output.status.success(), "status: {:?}; stderr: {}", output.status.code(), String::from_utf8_lossy(&output.stderr));
}

#[rustfmt::skip]
fn check_role(role: &str) {
    use wefton_isolation_rules::mount_plan::HostMaskInputs;
    let mut ran = false;
    super::retained_plan::tests::with_planned_policies(role == "reviewer", |policy, repo| {
        if policy.role != role || policy.network.mode != NetworkMode::Full || ran { return; }
        ran = true;
        let view = wefton_testkit::InView::new();
        let root = view.path().to_owned();
        let home = root.join(format!("home-{}", root.file_name().unwrap().to_str().unwrap()));
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(home.join(".codex")).unwrap();
        std::fs::write(home.join(".codex/auth.json"), "made-up-mask-secret").unwrap();
        let homes = vec![home.to_str().unwrap().to_owned()];
        let host = HostMaskInputs { user_homes: &homes, data_dir: home.to_str().unwrap(), login_dirs: &[], host_login_dir: None };
        let writable = policy.work_access != "ro";
        let original = repo.join("host-original");
        std::fs::write(&original, "unchanged").unwrap();
        let copy = home.join("review-copies/fixture/work/files");
        if role == "reviewer" { std::fs::create_dir_all(&copy).unwrap(); std::fs::write(copy.join("deliverable"), "copy").unwrap(); }
        // The review's own folder is granted to its turn, as the launch does it.
        let mut policy = policy.clone();
        if role == "reviewer" { policy.review_roots = vec![copy.to_str().unwrap().to_owned()]; }
        let policy = &policy;
        let workspace = if role == "reviewer" { copy.as_path() } else { Path::new(&policy.approved_root_identities[0]) };
        if role == "dispatcher" { std::fs::write(workspace.join("pack.md"), "pack").unwrap(); }
        // The dispatcher has no host view: only its pack folder and the system folders.
        let host_view = super::n01_process::host_masks_apply(role);
        let script = if writable { "echo marker > /work/rights-marker" } else { "if (echo marker > /work/rights-marker) 2>/dev/null; then exit 31; fi" };
        let name = format!("wefton-rights-{}", home.file_name().unwrap().to_str().unwrap());
        let host_root_path = std::path::PathBuf::from("/").join(&name);
        assert!(!host_root_path.exists());
        let extra = if role == "researcher" { format!("echo x > /{name}; if (echo x > \"/host$1/host-marker\") 2>/dev/null; then exit 34; fi;") } else { String::new() };
        // Nothing outside the pack folder: no /host, not the project repository ($2), not the home ($1).
        let pack_check = if role == "dispatcher" { format!("test -r /work/pack.md; echo x > /{name} 2>/dev/null || true; if test -e /host; then exit 38; fi; if test -e \"$2\"; then exit 39; fi; if test -e \"$1\"; then exit 40; fi;") } else { String::new() };
        let reviewer_check = if role == "reviewer" { "if (echo x > \"/host$2/reviewer-forbidden\") 2>/dev/null; then exit 35; fi;" } else { "" };
        let copy_check = if role == "reviewer" { "test -r /work/deliverable; if (echo x > \"/host$1/review-copies/fixture/work/files/rights-marker\") 2>/dev/null; then exit 37; fi;" } else { "" };
        let host_checks = if host_view { "test ! -e /host/etc; if (echo x > /host/new) 2>/dev/null; then exit 32; fi; if test -r \"/host$1/.codex/auth.json\"; then exit 33; fi;" } else { "" };
        let script = format!("{extra} {pack_check} {reviewer_check} {script}; {copy_check} {host_checks} cat /proc/net/dev");
        // The dispatcher has no host view that could reach the plain file.
        let script = if host_view { view.script(&script) } else { wefton_testkit::guest_script(&script) };
        let output = {
            // The launch covers wefton's data folder apart from the other masks (`linux_exec`):
            // a review copy lies below it.
            let masks: Vec<_> = super::n01_process::plan_host_masks(policy, &host, &[]).unwrap().iter().filter(|m| m.path != home).filter_map(|m| m.host_view_entry(m.path.to_str()?)).chain([view.shown()]).collect();
            let red_listed = if host_view { Some(wefton_isolation_backends::bwrap_launch::HostView::new(&masks, Some(&home), &home)) } else { None };
            let mounts = wefton_isolation_backends::bwrap_launch::scoped_mounts(workspace, red_listed, &std::env::current_exe().unwrap(), writable, &[], Path::new("/work")).unwrap();
            let mut command = Command::new("/usr/bin/bwrap");
            command.args(mounts);
            if policy.network.mode == NetworkMode::None { command.arg("--unshare-net"); }
            command.args(["--clearenv", "--chdir", "/work", "--", "/bin/sh", "-eu", "-c", &script, "rights"]).arg(&home).arg(repo).output().unwrap()
        };
        let output = wefton_testkit::started(wefton_testkit::output_streams, output);
        assert!(output.status.success(), "{role}: status {:?}, stderr: {}", output.status.code(), String::from_utf8_lossy(&output.stderr));
        let dev = String::from_utf8(output.stdout).unwrap();
        let interfaces: Vec<_> = dev.lines().filter_map(|line| line.split_once(':').map(|(name, _)| name.trim())).collect();
        assert!(interfaces.contains(&"lo"), "{dev}");
        assert!(interfaces.iter().any(|name| *name != "lo"), "{dev}");
        assert_eq!(std::fs::read_to_string(&original).unwrap(), "unchanged");
        if writable { assert_eq!(std::fs::read_to_string(workspace.join("rights-marker")).unwrap(), "marker\n"); } else { assert!(!repo.join("rights-marker").exists()); assert!(!host_root_path.exists()); assert!(!home.join("host-marker").exists()); }
    });
    assert!(ran, "missing planner policy for {role}");
}

#[test]
#[ignore = "requires a host with working /usr/bin/bwrap"]
fn real_iso_worker_rights() {
    check_role("worker");
}

#[test]
#[ignore = "requires a host with working /usr/bin/bwrap"]
fn real_iso_researcher_rights() {
    check_role("researcher");
}

#[test]
#[ignore = "requires a host with working /usr/bin/bwrap"]
fn real_iso_dispatcher_rights() {
    check_role("dispatcher");
}

#[test]
#[ignore = "requires a host with working /usr/bin/bwrap"]
fn real_iso_reviewer_rights() {
    check_role("reviewer");
}
