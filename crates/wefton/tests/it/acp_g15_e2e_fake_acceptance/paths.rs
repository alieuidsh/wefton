use super::*;
use wefton_transports::acp_manifest::{
    ManifestSource, expanded_manifest_login_dirs, parse_manifest,
};

#[test]
fn login_spellings_match_host_masks() {
    use wefton_isolation_rules::mount_plan::{HostMaskInputs, host_masks};
    let homes = ["/home/user".to_owned()];
    for os in ["linux", "windows"] {
        for (valid, dirs) in [
            (
                true,
                &[
                    "~/.peer",
                    "~/peer/dir",
                    "~/.peer/a.b",
                    "~/two words",
                    "~/登入",
                    "~/...",
                    "~/a-b",
                    "~/a_b",
                    "~/abc/xyz/123",
                    "~/x.y.z",
                ][..],
            ),
            (
                false,
                &[
                    "",
                    "~",
                    "~/",
                    "/tmp/x",
                    "relative",
                    "~//peer",
                    "~/./.peer",
                    "~/.peer/",
                    "~/.peer/.",
                    "~/.pe,er",
                    "~/../x",
                    "~/x/..",
                    "~/a//b",
                    "~/a/./b",
                    "~/a:b",
                    "~/a\\b",
                    "~/a\0b",
                    "~/a\rb",
                    "~/a\nb",
                    "~/a\tb",
                    "~/a/b//",
                    "~/./",
                    "~/..",
                ][..],
            ),
        ] {
            for dir in dirs {
                let mut m: Value = serde_json::from_str(DEMO).unwrap();
                m["login"][os]["dir"] = (*dir).into();
                let parsed = parse_manifest(&m.to_string(), ManifestSource::DataDir);
                if valid {
                    let dirs = expanded_manifest_login_dirs(&[parsed.unwrap()], &homes);
                    host_masks(&HostMaskInputs {
                        user_homes: &homes,
                        data_dir: "/data",
                        login_dirs: &dirs,
                        host_login_dir: None,
                    })
                    .unwrap();
                } else {
                    let e = parsed.unwrap_err();
                    assert_eq!(e.reason, "login_dir_not_canonical", "{dir:?}");
                    assert_eq!(e.field, format!("login.{os}.dir"));
                }
            }
        }
    }
}

#[test]
fn malformed_peer_is_refused_before_probe() {
    for dir in ["~/./.peer", "~//.peer", "~/.peer/", "~/.peer/.", "~/.pe,er"] {
        let f = AddFixture::new();
        assert_before_probe(&f, &DEMO.replace("~/.demo", dir), "login_dir_not_canonical");
    }
}
pub(super) fn assert_before_probe(f: &AddFixture, manifest: &str, reason: &str) {
    use std::os::unix::fs::PermissionsExt;
    let bin = f.dir.join("demo");
    fs::write(&bin, "#!/bin/sh\nexit 97\n").unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let out = f.add(manifest);
    assert!(
        !out.status.success() && String::from_utf8_lossy(&out.stderr).contains(reason),
        "{out:?}"
    );
    for path in [
        "runtimes/community/demo.json",
        "community-admissions.json",
        "community-audit.jsonl",
    ] {
        assert!(!f.data.join(path).exists(), "{path}");
    }
}

#[test]
fn real_iso_queued_turn_survives_invalid_peer() {
    lifecycle("invalid_peer");
}
pub(super) fn add_peer(dir: &Path, valid: bool, call: impl Fn(&[&str]) -> std::process::Output) {
    let peer = dir.join("peer");
    fs::copy(dir.join("wefton-fake-acp"), &peer).unwrap();
    let login = if valid { "~/.peer" } else { "~/./.peer" };
    fs::write(
        dir.join("peer.json"),
        DEMO.replace("unverified.demo", "unverified.peer")
            .replace("~/.demo", login),
    )
    .unwrap();
    let hash = digest_bytes(&fs::read(peer).unwrap());
    let o = call(&[
        "runtime",
        "community",
        "add",
        "--manifest",
        "peer.json",
        "--runtime-binary",
        dir.join("peer").to_str().unwrap(),
        "--pin-sha256",
        &hash,
        "--accept-unverified",
    ]);
    assert_eq!(o.status.success(), valid, "{o:?}");
    if !valid {
        assert!(String::from_utf8_lossy(&o.stderr).contains("login_dir_not_canonical"));
    }
}

#[test]
fn unresolved_reservation_refuses_login_directory() {
    let f = AddFixture::new();
    std::os::unix::fs::symlink("missing", f.home.join(".aws")).unwrap();
    let o = f.add(DEMO);
    assert!(
        !o.status.success()
            && String::from_utf8_lossy(&o.stderr).contains("community_login_reserved"),
        "{o:?}"
    );
}

#[test]
fn launch_templates_require_matching_capabilities() {
    for (arg, apply, reason) in [
        ("--plain", "restart_arg", "bad_effort"),
        ("--effort={effort}", "set_config_option", "bad_effort"),
        (
            "{session_id}",
            "none",
            "acp_manifest_placeholder_unresolved",
        ),
        ("{model}", "none", "bad_models"),
    ] {
        let mut m: Value = serde_json::from_str(DEMO).unwrap();
        m["launch"]["args"] = serde_json::json!([arg]);
        m["models"] = serde_json::json!({"kind":"none","key":null});
        if apply != "set_config_option" {
            m["effort"]["apply"] = serde_json::json!({"kind":apply,"key":null});
        }
        assert_before_probe(&AddFixture::new(), &m.to_string(), reason);
    }
}

#[test]
fn bad_launch_environment_names_only_the_field() {
    let f = AddFixture::new();
    let mut m: Value = serde_json::from_str(DEMO).unwrap();
    m["launch"]["env"] = serde_json::json!({"X":"{bogus}"});
    let o = f.add(&m.to_string());
    let error = String::from_utf8_lossy(&o.stderr);
    assert!(
        !o.status.success()
            && error.contains("acp_manifest_placeholder_unresolved")
            && error.contains("launch.env.X")
            && !error.contains("bogus"),
        "{o:?}"
    );
}

#[test]
fn real_iso_sandbox_write_only_reaches_private_store() {
    lifecycle("store");
}
#[test]
fn real_iso_legacy_login_requires_explicit_sign_in() {
    if !super::nested_bwrap_available() {
        return;
    }
    lifecycle("legacy");
}
#[test]
fn real_iso_launch_ignores_broken_host_reservation() {
    lifecycle("broken");
}
#[test]
fn real_iso_directory_free_launch_ignores_broken_peer_reservation() {
    lifecycle("no_login");
}
pub(super) fn prepare_login_case(s: &str, home: &Path, m: &mut Value) {
    if s == "no_login" {
        for os in ["linux", "windows"] {
            m["login"][os] = "env_key".into();
        }
        m["launch"]["args"] = serde_json::json!([]);
    }
    if s == "shared" {
        m["login"]["linux"]["dir"] = "~/.peer".into();
    }
    if s.starts_with("mount_") {
        m["login"]["linux"]["dir"] = "~/.x/bin".into();
        m["launch"]["env"]["FAKE_ACP_PID_FILE"] = "{state_dir}/guest-state-write".into();
    }
    if s == "store" {
        fs::create_dir_all(home.join(".local/bin")).unwrap();
        m["login"]["linux"]["dir"] = "~/.local/bin".into();
    }
}
pub(super) fn check_login_case(
    s: &str,
    home: &Path,
    data: &Path,
    call: impl FnOnce() -> std::process::Output,
) -> bool {
    let store = data.join("logins/community/unverified.demo");
    match s {
        "broken" | "no_login" => std::os::unix::fs::symlink("missing", home.join(".aws")).unwrap(),
        "legacy" => {
            if store.exists() {
                fs::remove_dir(&store).unwrap();
            }
        }
        "store" | "shared" => {}
        _ => return false,
    }
    let o = call();
    let err = String::from_utf8_lossy(&o.stderr);
    match s {
        "legacy" => assert!(
            !o.status.success()
                && err.contains("wefton runtime community login --runtime unverified.demo")
                && err.contains("登入"),
            "{o:?}"
        ),
        "shared" => {
            assert!(o.status.success(), "{o:?}");
            assert!(store.join("methods").exists());
            assert_eq!(
                fs::read_dir(data.join("logins/community/unverified.peer"))
                    .unwrap()
                    .count(),
                0
            );
        }
        "store" => {
            assert!(o.status.success(), "{o:?}");
            assert_eq!(fs::read_dir(home.join(".local/bin")).unwrap().count(), 0);
            assert!(
                fs::read_to_string(store.join("methods"))
                    .unwrap()
                    .contains("session/prompt")
            );
        }
        _ => assert!(o.status.success(), "{o:?}"),
    }
    true
}

#[test]
fn real_iso_same_guest_directory_uses_separate_stores() {
    lifecycle("shared");
}

#[test]
fn real_iso_next_launch_refuses_absolute_state_link() {
    lifecycle("mount_absolute");
}

#[test]
fn real_iso_next_launch_refuses_relative_state_link() {
    lifecycle("mount_relative");
}

#[test]
fn real_iso_next_launch_refuses_leaf_link() {
    lifecycle("mount_leaf");
}

#[test]
fn real_iso_next_launch_refuses_non_directory() {
    lifecycle("mount_file");
}

pub(super) fn check_mount(
    s: &str,
    data: &Path,
    agent: &str,
    resume: impl FnOnce() -> std::process::Output,
) {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let state = data.join("agent-state").join(agent).join("community");
    assert!(state.join("guest-state-write").is_file());
    let parent = state.join(".x");
    let leaf = parent.join("bin");
    for dir in [&parent, &leaf] {
        assert_eq!(
            fs::symlink_metadata(dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    let outside = data.with_file_name("outside");
    fs::create_dir(&outside).unwrap();
    fs::remove_dir(&leaf).unwrap();
    if s == "mount_leaf" {
        symlink(&outside, &leaf).unwrap();
    } else {
        fs::remove_dir(&parent).unwrap();
        if s == "mount_file" {
            fs::write(&parent, "fixture").unwrap();
        } else {
            // During Bubblewrap setup the temporary root contains oldroot.
            let prefix = if s == "mount_absolute" {
                "/oldroot"
            } else {
                "../../../../oldroot"
            };
            symlink(format!("{prefix}{}", outside.display()), &parent).unwrap();
        }
    }
    let trace = data.join("logins/community/unverified.demo/methods");
    let before = fs::read(&trace).unwrap();
    let out = resume();
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    assert_eq!(before, fs::read(&trace).unwrap());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{out:?}");
    let (notice, err) = err.split_once('\n').unwrap_or_else(|| panic!("{err}"));
    assert!(notice.contains("WEFTON_RUNNER_AUTO_START=0"), "{notice}");
    assert_eq!(err.lines().count(), 1, "{err}");
    for text in [
        agent,
        ".x/bin",
        "Move aside",
        "移開",
        "community_login_mount_invalid",
    ] {
        assert!(err.contains(text), "{err}");
    }
}
