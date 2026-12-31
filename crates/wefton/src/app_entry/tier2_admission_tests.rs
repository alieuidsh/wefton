use super::*;
use crate::app_entry::tier2_runtime::{AppTier2Runtime, resolve_admitted_executable};
use std::os::unix::fs::PermissionsExt;
use wefton_library::tier2::Tier2Runtime;

fn admit_fixture(rig: &Rig) -> PathBuf {
    let binary = write_bin(rig, "muse", MUSE_BYTES);
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    let digest = sha256_hex(MUSE_BYTES);
    seed_envelope(rig, Some(&digest), None);
    admit_muse(rig, &binary, &digest);
    binary
}

fn rewrite_registry_path(rig: &Rig, path: &str) {
    let file = rig.base.join("runtimes/registry.json");
    let text = std::fs::read_to_string(&file).expect("admission writes a registry");
    let mut doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    let runtimes = doc["runtimes"].as_array_mut().expect("runtimes array");
    let entry = runtimes
        .iter_mut()
        .find(|entry| entry["id"] == MUSE)
        .expect("an admitted muse row");
    entry["path"] = serde_json::Value::String(path.to_owned());
    std::fs::write(&file, serde_json::to_string(&doc).unwrap()).unwrap();
}

#[test]
fn real_iso_round4_admitted_muse_requires_isolated_home() {
    let me = std::env::current_exe().unwrap();
    const MARK: &str = "WEFTON_TEST_TIER2_HOME";
    if std::env::var_os(MARK).is_none() {
        assert!(Path::new("/usr/bin/bwrap").is_file(), "requires bubblewrap");
        // The launched guest runs below the turn supervisor, and only the
        // real `wefton` binary serves as the helper: the child carries the
        // override at it. Without `test-runtime`, or without the binary,
        // the premise is absent and the test skips.
        if !cfg!(feature = "test-runtime") {
            eprintln!(
                "SKIP: rerun with --features test-runtime (the helper override is compiled out otherwise)"
            );
            return;
        }
        let mut dir = me.clone();
        dir.pop();
        if dir.file_name().is_some_and(|name| name == "deps") {
            dir.pop();
        }
        let binary = dir.join("wefton");
        if !binary.is_file() {
            eprintln!("SKIP: no wefton binary next to the test binary (build the workspace first)");
            return;
        }
        // TMPDIR may be a symlink. The admitted login path must have no symlink components.
        let home = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        std::fs::create_dir(home.path().join(".codex")).unwrap();
        let dir = home.path().join(".config/muse");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::File::create_new(dir.join("unrelated")).unwrap();
        std::fs::File::create_new(dir.join("auth.json")).unwrap();
        // Only wefton's own sign-in counts.
        let own = home
            .path()
            .join(".local/share/wefton/sign-ins/meta.muse/muse");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::File::create_new(own.join("auth.json")).unwrap();
        std::fs::File::create_new(own.join(".auth.json.lock")).unwrap();
        let result = wefton_testkit::command_from(me)
            .args([
                "real_iso_round4_admitted_muse_requires_isolated_home",
                "--nocapture",
            ])
            .env("HOME", home.path())
            // No scoping in the child: the unit binary owns no
            // re-entry dispatch, so it pins the pre-scoping guest
            // behavior (the border test pins the scoped shape with
            // the real helper).
            .env("WEFTON_TEST_FORCE_NO_LANDLOCK", "1")
            .env(MARK, "1")
            .env("WEFTON_TEST_SELF_EXECUTABLE", &binary)
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("CODEX_HOME")
            .status()
            .unwrap();
        assert!(result.success());
        return;
    }
    let rig = rig();
    // The tier-2 binding resolves wefton's own store, so the
    // child plants the login there (the parent's home files are decoys).
    let logins = rig.base.join("logins");
    let muse_dir = logins.join("meta.muse/muse");
    std::fs::create_dir_all(&muse_dir).unwrap();
    std::fs::set_permissions(&logins, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(
        logins.join("meta.muse"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    std::fs::set_permissions(&muse_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(muse_dir.join("auth.json"), b"{}").unwrap();
    std::fs::set_permissions(
        muse_dir.join("auth.json"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let fake = br##"#!/bin/sh
set -eu
cat >/dev/null
test "$PWD" = /work
test -f /work/mosaic.png
test "$HOME" = /tmp/home
test "$XDG_CONFIG_HOME" = "$HOME/.config"
test "$(cat "$XDG_CONFIG_HOME/muse/auth.json")" = "{}"
test -f "$XDG_CONFIG_HOME/muse/auth.json"
test ! -w "$XDG_CONFIG_HOME/muse/auth.json"
test ! -e "$XDG_CONFIG_HOME/muse/unrelated"
test ! -e "$HOME/.codex"
printf '{"payload":{"kind":"run_output_delta","text":"bound"}}\n'
printf '{"payload":{"kind":"run_terminal","terminal":"completed"}}\n'
"##;
    let binary = write_bin(&rig, "muse", fake);
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    let digest = sha256_hex(fake);
    seed_envelope(&rig, Some(&digest), None);
    admit_muse(&rig, &binary, &digest);
    std::fs::write(
        rig.base.join("sandbox.json"),
        r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"full"}"#).unwrap();
    let runtime = AppTier2Runtime::new(rig.base.clone());
    let reply = runtime
        .read(MUSE, b"fixture", "read", Duration::from_secs(10))
        .unwrap();
    assert_eq!(reply.text.trim(), "bound");
}

#[test]
fn tier2_non_canonical_path_refusal_names_the_file() {
    let rig = rig();
    admit_fixture(&rig);
    rewrite_registry_path(&rig, "muse");
    let error = resolve_admitted_executable(&rig.base, MUSE, "wefton library")
        .err()
        .expect("a relative path refuses");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(
        error.message.contains("path is not canonical: muse"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains("路徑不是規範路徑：muse"),
        "{}",
        error.message
    );
}

#[test]
fn tier2_pin_failure_refusal_names_the_file() {
    let rig = rig();
    let binary = admit_fixture(&rig);
    std::fs::remove_file(&binary).unwrap();
    let error = resolve_admitted_executable(&rig.base, MUSE, "wefton library")
        .err()
        .expect("a missing binary refuses");
    assert_eq!(error.code, ErrorCode::Forbidden);
    let path = binary.to_str().unwrap();
    assert!(error.message.contains("pin failed"), "{}", error.message);
    assert!(
        error.message.matches(path).count() == 2,
        "both languages name the file: {}",
        error.message
    );
}

#[test]
fn tier2_digest_mismatch_refusal_names_the_file() {
    let rig = rig();
    let binary = admit_fixture(&rig);
    std::fs::write(&binary, b"#!/bin/sh\necho swapped\n").unwrap();
    let error = resolve_admitted_executable(&rig.base, MUSE, "wefton library")
        .err()
        .expect("a swapped binary refuses");
    assert_eq!(error.code, ErrorCode::Forbidden);
    let path = binary.to_str().unwrap();
    assert!(
        error.message.contains("binary digest mismatch"),
        "{}",
        error.message
    );
    assert!(
        error.message.matches(path).count() == 2,
        "both languages name the file: {}",
        error.message
    );
}

/// The Tier-2 table arm: the admitted resolve (the Tier-2 pass's guard
/// point) works while its install is free and refuses with the busy
/// sentence while the install is held exclusive, starting nothing.
#[test]
fn tier2_resolve_refuses_while_its_install_is_held_exclusive() {
    let rig = rig();
    let binary = admit_fixture(&rig);
    let digest = sha256_hex(&std::fs::read(&binary).unwrap());
    let (held, pinned) = resolve_admitted_executable(&rig.base, MUSE, "wefton library")
        .expect("the resolve works while its install is free");
    assert_eq!(held.path(), pinned.path());
    drop(held);
    let install = format!("host-{digest}");
    let _held = wefton_host_state::run_locks::take_exclusive(
        &rig.base,
        &wefton_host_state::run_locks::run_key(MUSE, &install),
    )
    .unwrap();
    let error = resolve_admitted_executable(&rig.base, MUSE, "wefton library")
        .err()
        .expect("the resolve refuses while its install is held");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "install_busy".into()
        )),
        "{}",
        error.message
    );
    assert!(
        error.message.contains("meta.muse") && error.message.contains("wefton library"),
        "{}",
        error.message
    );
}

/// A file renamed onto the program's path while the start waits for the
/// install's lock is refused: the lock would be held for other bytes.
#[cfg(target_os = "linux")]
#[test]
fn tier2_resolve_refuses_a_program_swapped_while_it_waited() {
    let rig = rig();
    let binary = admit_fixture(&rig);
    let digest = sha256_hex(&std::fs::read(&binary).unwrap());
    let exclusive = wefton_host_state::run_locks::take_exclusive(
        &rig.base,
        &wefton_host_state::run_locks::run_key(MUSE, &format!("host-{digest}")),
    )
    .unwrap();
    std::thread::scope(|scope| {
        let waiter = scope.spawn(|| resolve_admitted_executable(&rig.base, MUSE, "wefton library"));
        // Long enough for the pin, well inside the shared taker's wait.
        std::thread::sleep(std::time::Duration::from_millis(700));
        let next = binary.with_extension("next");
        std::fs::write(&next, b"#!/bin/sh\necho other\n").unwrap();
        std::fs::set_permissions(&next, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&next, &binary).unwrap();
        drop(exclusive);
        let error = waiter
            .join()
            .unwrap()
            .err()
            .expect("other bytes are refused");
        assert!(
            error.message.contains("changed after pin"),
            "{}",
            error.message
        );
    });
}
