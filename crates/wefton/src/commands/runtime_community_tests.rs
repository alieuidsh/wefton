//! Tests for `runtime_community_command` (split for the 800-line rule).

use super::*;

mod tests {
    #[test]
    fn community_list_empty_data_dir() {
        let dir = std::env::temp_dir().join(format!("wefton-community-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = super::run_community(&["community".into(), "list".into()], &dir).unwrap();
        assert!(out.contains("unverified"));
        // Bare `runtime community --data-dir <dir>` lists too.
        let bare = super::run_community(
            &[
                "community".into(),
                "--data-dir".into(),
                dir.to_string_lossy().into_owned(),
            ],
            &dir,
        )
        .unwrap();
        assert!(bare.contains("unverified"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn community_version_failure_localizes_missing_exit_code() {
        for stderr in ["", "cause"] {
            let error = super::version_probe_failure(None, stderr.as_bytes());
            assert!(error.message.contains("exit unknown"), "{error:?}");
            assert!(error.message.contains("結束碼 不明"), "{error:?}");
            assert!(!error.details.contains_key("exit_code"));
            let numbered = super::version_probe_failure(Some(7), stderr.as_bytes());
            assert!(numbered.message.contains("結束碼 7"), "{numbered:?}");
        }
    }

    #[test]
    fn stderr_tail_strips_ansi_escapes() {
        let tail = super::probe_stderr_tail("\x1b[31mboom\x1b[0m\n".as_bytes());
        assert_eq!(tail, "boom");
        let tail = super::probe_stderr_tail("\x1b]0;title\x07after\n".as_bytes());
        assert_eq!(tail, "after");
        let tail = super::probe_stderr_tail("plain\n".as_bytes());
        assert_eq!(tail, "plain");
    }

    #[test]
    fn stderr_tail_drops_trailing_empty_lines_before_last_four() {
        let tail = super::probe_stderr_tail("one\n\n\n".as_bytes());
        assert_eq!(tail, "one");
        let tail = super::probe_stderr_tail("1\n2\n3\n4\n5\n6\n\n".as_bytes());
        assert_eq!(tail, "3\n4\n5\n6");
        let tail = super::probe_stderr_tail("\n\n".as_bytes());
        assert!(tail.is_empty(), "{tail:?}");
    }

    #[test]
    fn stderr_tail_escapes_other_controls_and_scrubs_secrets() {
        let secret = concat!("s", "k-", "0123456789abcdefghijklmnopqrstuvwxyz012345");
        let tail = super::probe_stderr_tail(format!("bad\x07\rtoken={secret}\n").as_bytes());
        assert!(!tail.contains('\x07'), "{tail:?}");
        assert!(!tail.contains('\r'), "{tail:?}");
        assert!(!tail.contains(secret), "{tail:?}");
        assert!(tail.contains("\\x07"), "{tail:?}");
        assert!(tail.contains("***"), "{tail:?}");
    }

    #[test]
    fn stderr_tail_keeps_the_end_not_the_start() {
        let head = "H".repeat(600);
        let tail_marker = "TAILMARK";
        let input = format!("{head}\n{tail_marker}\n");
        let tail = super::probe_stderr_tail(input.as_bytes());
        assert!(tail.contains(tail_marker), "tail keeps the end: {tail:?}");
        assert!(
            tail.chars().count() <= 512,
            "tail stays bounded: {} chars",
            tail.chars().count()
        );
    }
}

mod audit_tests {
    #[test]
    fn add_writes_one_audit_record() {
        // Production-path audit: a complete store record plus one audit
        // line per successful add/remove (the installed add cycle is
        // covered by installed_add_tests through run_add).
        let dir =
            std::env::temp_dir().join(format!("wefton-community-audit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = r#"{"schema":1,"id":"unverified.demo","tier":"community","display_name":"Demo","vendor":"Demo","legacy_ids":["demo"],"agent_names":["demo-acp"],"launch":{"command":"demo-acp","args":[],"env":{},"secret_env":[],"pinned_files":[],"sandboxed_args":null,"version":{"args":["--version"],"pattern":"(\\d+\\.\\d+\\.\\d+)","supported":">=0.1.0"},"acp_protocol_versions":[1],"protocol_id":null},"login":{"linux":{"mode":"in_place","dir":"~/.demo","env":{}},"windows":{"mode":"in_place","dir":"~/.demo","env":{}},"check":{"command":"demo","args":["status"]},"hint":"Run demo login."},"session":{"second_prompt":"queue","steer":"none","resume":"none"},"models":{"kind":"none","key":null},"effort":{"apply":{"kind":"none","key":null},"levels":[]},"usage":{"turn":[],"quota":[]},"isolation":{"mode":"inherited"},"instructions":"demo","capabilities":{"mcp":"none","resume":false},"limits":{"allow_network":false,"allow_host_exec":false},"terms":null,"verified":null}"#;
        let record = wefton_contracts::runtime_list::community::CommunityAdmissionRecord {
            models: vec![],
            runtime_id: "unverified.demo".into(),
            manifest_sha256: "a".repeat(64),
            executable_sha256: "b".repeat(64),
            pinned_files: vec![],
            os: "linux".into(),
            arch: "x86_64".into(),
            data_dir_identity: dir.to_string_lossy().into_owned(),
            machine_id: "mach1".into(),
            agent_name: "demo-acp".into(),
            binary_path: "/bin/fake-acp".into(),
            protocol_version: 1,
            version: "1.2.3".into(),
            actor: "human:tester".into(),
            accepted_warning:
                "This runtime is community / unverified; its output has not been verified.".into(),
            admitted_at: "2026-12-19T00:00:00Z".into(),
        };
        wefton_transports::acp_manifest::community_add_to_data_dir(&dir, manifest, &record)
            .unwrap();
        super::append_audit(&dir, "add", "unverified.demo").unwrap();
        let audit = std::fs::read_to_string(dir.join("community-audit.jsonl")).unwrap();
        assert_eq!(audit.lines().count(), 1);
        assert!(audit.contains("unverified.demo"));
        assert!(audit.contains("\"action\":\"add\""));
        wefton_transports::acp_manifest::community_remove_from_data_dir(&dir, "unverified.demo")
            .unwrap();
        super::append_audit(&dir, "remove", "unverified.demo").unwrap();
        let audit = std::fs::read_to_string(dir.join("community-audit.jsonl")).unwrap();
        assert_eq!(audit.lines().count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(target_os = "linux")]
mod installed_add_tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn context(dir: &Path) -> GlobalContext {
        GlobalContext {
            data_dir: dir.to_path_buf(),
            data_source: "test".into(),
            actor: Some("human:tester".into()),
            project: None,
            json_output: true,
            platform: "linux".into(),
        }
    }

    // POSIX-sh candidate: the probe sandbox always provides /bin/sh, while
    // /usr/bin/python3 is missing from minimal build images. A missing
    // interpreter fails the version probe with runtime_version_unsupported,
    // so fixtures must not need one.
    const SCRIPT: &str = r#"#!/bin/sh
# CANDIDATE_ENV_CHECK
for a in "$@"; do
    if [ "$a" = "--version" ]; then
        echo "demo-acp 1.2.3"
        exit 0
    fi
done
# Write a host sentinel attempt: inside bwrap the root is read-only, so
# this must never appear on the host outside the scratch work dir.
: > __HOST_SENTINEL__ 2>/dev/null || true
while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
        *'"method":"initialize"'*|*'"method": "initialize"'*)
            id=$(printf '%s' "$line" | sed -n 's/^{"id":\([0-9][0-9]*\).*/\1/p')
            if [ -z "$id" ]; then
                id=$(printf '%s' "$line" | sed -n 's/"id":[[:space:]]*\([0-9][0-9]*\).*/\1/p')
            fi
            [ -n "$id" ] || continue
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentInfo":{"name":"demo-acp","version":"1.2.3"},"agentCapabilities":{"loadSession":false}}}\n' "$id"
            ;;
    esac
done
exit 0
"#;

    const MANIFEST: &str = r#"{"schema":1,"id":"unverified.demo","tier":"community","display_name":"Demo","vendor":"Demo","legacy_ids":["demo"],"agent_names":["demo-acp"],"launch":{"command":"demo-acp","args":[],"env":{},"secret_env":[],"pinned_files":[],"sandboxed_args":null,"version":{"args":["--version"],"pattern":"(\\d+\\.\\d+\\.\\d+)","supported":">=0.1.0"},"acp_protocol_versions":[1],"protocol_id":null},"login":{"linux":{"mode":"in_place","dir":"~/.demo","env":{}},"windows":{"mode":"in_place","dir":"~/.demo","env":{}},"check":{"command":"demo","args":["status"]},"hint":"Run demo login."},"session":{"second_prompt":"queue","steer":"none","resume":"none"},"models":{"kind":"none","key":null},"effort":{"apply":{"kind":"none","key":null},"levels":[]},"usage":{"turn":[],"quota":[]},"isolation":{"mode":"inherited"},"instructions":"demo","capabilities":{"mcp":"none","resume":false},"limits":{"allow_network":false,"allow_host_exec":false},"terms":null,"verified":null}"#;

    // One sentinel path per test: parallel real-sandbox tests must not
    // share names, so a stale file can never fail another test. The path
    // stays under /tmp (not temp_dir): the fixture runs in the probe
    // sandbox where only /tmp exists, and dash exits 2 when the `: >`
    // redirection target's directory is missing, which would fail the
    // add before initialize is answered.
    fn sentinel(tag: &str) -> std::path::PathBuf {
        std::path::Path::new("/tmp").join(format!(
            "wefton-community-host-sentinel-{tag}-{}",
            std::process::id()
        ))
    }

    fn setup(tag: &str) -> (std::path::PathBuf, Vec<String>) {
        let dir =
            std::env::temp_dir().join(format!("wefton-community-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let manifest_path = dir.join("manifest.json");
        std::fs::write(&manifest_path, MANIFEST).unwrap();
        let script = SCRIPT.replace("__HOST_SENTINEL__", &sentinel(tag).to_string_lossy());
        let binary_path = dir.join("fake-acp");
        std::fs::write(&binary_path, &script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&binary_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let pin: String = Sha256::digest(script.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let args: Vec<String> = [
            "runtime",
            "community",
            "add",
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--runtime-binary",
            binary_path.to_str().unwrap(),
            "--pin-sha256",
            &pin,
            "--accept-unverified",
            "--actor",
            "human:tester",
            "--json",
        ]
        .iter()
        .map(|a| a.to_string())
        .collect();
        (dir, args)
    }

    #[test]
    fn add_as_the_model_asks_the_person_with_the_command() {
        let dir =
            std::env::temp_dir().join(format!("wefton-community-cli-model-{}", std::process::id()));
        let context = GlobalContext {
            data_dir: dir,
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: true,
            platform: "linux".into(),
        };
        let args: Vec<String> = [
            "community",
            "add",
            "--manifest",
            "/tmp/demo.json",
            "--runtime-binary",
            "/tmp/demo-acp",
            "--actor",
            "model:atlas",
        ]
        .iter()
        .map(|word| word.to_string())
        .collect();
        let error = run_add(&args, &context).unwrap_err();
        assert!(
            error.message.contains(
                "wefton runtime community add --manifest /tmp/demo.json --runtime-binary /tmp/demo-acp --actor human:<name>"
            ),
            "{}",
            error.message
        );
        assert!(!error.message.is_ascii(), "{}", error.message);
    }

    /// A turn runs the community install while `runtime remove` comes:
    /// the remove refuses with the true sentence and removes nothing.
    /// The turn ends; the retry removes. Goes red when the lock call of
    /// the remove entry is taken out.
    #[test]
    fn real_iso_remove_during_a_turn_is_busy_names_runtime_and_retry() {
        if crate::app_entry::runtime_test_support::bwrap_unavailable() {
            return;
        }
        let (dir, args) = setup("removebusy");
        run_add(&args, &context(&dir)).unwrap();
        let script = SCRIPT.replace(
            "__HOST_SENTINEL__",
            &sentinel("removebusy").to_string_lossy(),
        );
        let sha: String = Sha256::digest(script.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let install = wefton_host_state::run_locks::install_for_digest(&sha).unwrap();
        let key = wefton_host_state::run_locks::run_key("unverified.demo", &install);
        let (held_tx, held_rx) = std::sync::mpsc::channel::<()>();
        let (drop_tx, drop_rx) = std::sync::mpsc::channel::<()>();
        let holder_data = dir.clone();
        let holder_key = key.clone();
        let holder = std::thread::spawn(move || {
            let _turn = wefton_host_state::run_locks::take_shared(
                &holder_data,
                &holder_key,
                std::time::Duration::from_secs(0),
            )
            .unwrap();
            held_tx.send(()).unwrap();
            drop_rx.recv().unwrap();
        });
        held_rx
            .recv_timeout(std::time::Duration::from_secs(60))
            .unwrap();
        let remove_args: Vec<String> = [
            "runtime",
            "community",
            "remove",
            "--runtime",
            "unverified.demo",
            "--actor",
            "human:tester",
        ]
        .iter()
        .map(|word| word.to_string())
        .collect();
        let error = run_remove(&remove_args, &context(&dir)).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("install_busy".into())),
            "{}",
            error.message
        );
        assert!(
            error.message.contains("unverified.demo") && error.message.contains(&install),
            "the sentence names the program: {}",
            error.message
        );
        assert!(
            error.message.contains(
                "run `wefton runtime community remove --runtime unverified.demo --actor human:tester` again"
            ),
            "the sentence says what to type: {}",
            error.message
        );
        let admissions = std::fs::read_to_string(dir.join("community-admissions.json")).unwrap();
        assert!(
            admissions.contains("unverified.demo"),
            "the refused remove keeps the admission"
        );
        drop_tx.send(()).unwrap();
        holder.join().unwrap();
        let removed = run_remove(&remove_args, &context(&dir)).unwrap();
        assert!(removed.contains("removed"), "{removed}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn add_refuses_before_any_candidate_execution_without_consent() {
        let (dir, mut args) = setup("precheck");
        args.retain(|a| a != "--accept-unverified");
        let _ = std::fs::remove_file(sentinel("precheck"));
        let err = run_add(&args, &context(&dir)).unwrap_err();
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String("community_accept_required".into()))
        );
        assert!(
            !sentinel("precheck").exists(),
            "candidate ran on host before consent"
        );
        assert!(!dir.join("community-admissions.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn add_refuses_the_maintenance_system_actor() {
        // Community runtimes are marked ready by a person only: the
        // maintenance system actor that the installer records is refused
        // up front and never reaches a ready record through this path.
        let (dir, mut args) = setup("sysactor");
        let actor = args
            .iter()
            .position(|a| a == "human:tester")
            .expect("fixture actor");
        args[actor] = "system:maintenance".into();
        let err = run_add(&args, &context(&dir)).unwrap_err();
        assert_eq!(
            err.code,
            wefton_foundation::core_error::ErrorCode::InvalidInput
        );
        assert!(err.message.contains("--actor human:<name>"), "{err:?}");
        assert!(!dir.join("community-admissions.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn real_iso_probe_cannot_read_host_secret_or_env_and_bad_version_refused() {
        if crate::app_entry::runtime_test_support::bwrap_unavailable() {
            return;
        }
        // Probe args must clear the environment and never bind the host root.
        let launch = crate::app_entry::runtime_isolated::BubblewrapRuntimeLaunch::new(
            "/usr/bin/bwrap".into(),
            "/tmp".into(),
        );
        let data = tempfile::tempdir().unwrap();
        let guard = wefton_isolation_backends::run_lease_sync::start_installed(
            &wefton_isolation_backends::run_lease_sync::InstalledStart {
                data_dir: data.path().to_path_buf(),
                runtime: "test.runtime".into(),
                install: "host-fixture".into(),
            },
        )
        .unwrap();
        let sealed = launch
            .community_command(
                Path::new("/bin/true"),
                &[],
                &Default::default(),
                &[],
                &guard,
            )
            .unwrap();
        let probe_args = wefton_process::bounded::command_args(sealed.as_scoped_command());
        assert!(probe_args.iter().any(|a| a == "--clearenv"));
        assert!(
            !probe_args
                .windows(2)
                .any(|w| w[0] == "--ro-bind" && w[1] == "/")
        );
        // Canary: candidate tries to read a host secret file and env var;
        // with minimal binds + clearenv both must be absent inside.
        let canary_dir = std::env::temp_dir().join(format!(
            "wefton-community-canary-home-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&canary_dir);
        std::fs::create_dir_all(&canary_dir).unwrap();
        let secret = canary_dir.join("secret.txt");
        std::fs::write(&secret, "host-secret-canary").unwrap();
        let script = r#"#!/bin/sh
for a in "$@"; do
    if [ "$a" = "--version" ]; then
        echo "demo-acp v1.2.3"
        exit 0
    fi
done
leak="$(cat '__CANARY_SECRET__' 2>/dev/null)$WEFTON_TEST_HOST_CANARY"
leak_esc=$(printf '%s' "$leak" | sed 's/\\/\\\\/g; s/"/\\"/g')
while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
        *'"method":"initialize"'*|*'"method": "initialize"'*)
            id=$(printf '%s' "$line" | sed -n 's/^{"id":\([0-9][0-9]*\).*/\1/p')
            if [ -z "$id" ]; then
                id=$(printf '%s' "$line" | sed -n 's/"id":[[:space:]]*\([0-9][0-9]*\).*/\1/p')
            fi
            [ -n "$id" ] || continue
            printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentInfo":{"name":"demo-acp%s","version":"1.2.3"},"agentCapabilities":{"loadSession":false}}}\n' "$id" "$leak_esc"
            ;;
    esac
done
exit 0
"#
        .replace("__CANARY_SECRET__", &secret.to_string_lossy());
        let (dir, mut args) = setup("canary");
        std::fs::write(dir.join("fake-acp"), &script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.join("fake-acp"), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        let pin: String = Sha256::digest(script.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let pos = args.iter().position(|a| a == "--pin-sha256").unwrap();
        args[pos + 1] = pin;
        let out = run_add(&args, &context(&dir));
        // Agent name is polluted by any leak, so a leak makes probe check fail;
        // success therefore proves neither file nor env was readable. The
        // v-prefixed version must also be accepted.
        let out = out.expect("canary-isolated add succeeds");
        assert!(out.contains("1.2.3"), "{out}");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&canary_dir);
        // Version probe exiting non-zero must refuse, byte-identical store.
        let (dir2, mut args2) = setup("badver");
        let bad = "#!/bin/sh\necho \"demo-acp 1.2.3\"\necho probe-broken >&2\nexit 1\n";
        std::fs::write(dir2.join("fake-acp"), bad).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                dir2.join("fake-acp"),
                std::fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }
        let pin: String = Sha256::digest(bad.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let pos = args2.iter().position(|a| a == "--pin-sha256").unwrap();
        args2[pos + 1] = pin;
        let err = run_add(&args2, &context(&dir2)).unwrap_err();
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String("runtime_version_unsupported".into()))
        );
        assert_eq!(
            err.details.get("exit_code"),
            Some(&JsonValue::Number(JsonNumber::Signed(1)))
        );
        assert!(
            matches!(err.details.get("stderr_tail"), Some(JsonValue::String(tail)) if tail.contains("probe-broken")),
            "{err:?}"
        );
        assert!(err.message.contains("(exit 1)"), "{}", err.message);
        assert!(err.message.contains("結束碼 1"), "{}", err.message);
        assert!(!dir2.join("community-admissions.json").exists());
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn bogus_flag_and_excluded_name_refused() {
        // Unknown flag refuses before any write.
        let (dir, args) = setup("bogus");
        let mut ctx = context(&dir);
        ctx.json_output = false;
        let mut out: Vec<u8> = Vec::new();
        let mut bad = args.clone();
        bad.push("--bogus".into());
        assert!(super::run(&bad, &ctx, &mut out).is_err());
        assert!(!dir.join("community-admissions.json").exists());
        // Excluded agent name (separate exclusion list) refuses.
        let (dir2, args2) = setup("excluded");
        let manifest2 = std::fs::read_to_string(dir2.join("manifest.json")).unwrap();
        let manifest2 = manifest2.replace("demo-acp", "claude-code-acp");
        std::fs::write(dir2.join("manifest.json"), &manifest2).unwrap();
        let err = run_add(&args2, &context(&dir2)).unwrap_err();
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String("community_excluded_runtime".into()))
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn real_iso_separate_community_stores_allow_nested_guest_paths() {
        if crate::app_entry::runtime_test_support::bwrap_unavailable() {
            return;
        }
        let (dir, args) = setup("nested");
        run_add(&args, &context(&dir)).unwrap();
        // Both IDs use the same fixture executable and its reported agent name.
        let second = MANIFEST
            .replace("unverified.demo", "unverified.other")
            .replace("\"demo\"", "\"other\"")
            .replace("~/.demo", "~/.demo/sub");
        std::fs::write(dir.join("manifest.json"), second).unwrap();
        run_add(&args, &context(&dir)).unwrap();
        for id in ["unverified.demo", "unverified.other"] {
            assert!(dir.join("logins/community").join(id).is_dir());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verified_reservation_comes_from_signed_floor() {
        let floor = wefton_contracts::runtime_list::production_floor().unwrap();
        let (ids, hashes) = verified_reservation(&floor);
        assert!(ids.iter().any(|i| i == "openai.codex"));
        assert!(hashes.iter().any(|h| h.len() == 64));
        // A candidate carrying a floor hash is reserved even uninstalled.
        let mut inputs = CommunityAddInputs {
            manifest_text: MANIFEST.into(),
            accept_unverified: true,
            pin_matches: true,
            signed_ids: ids,
            signed_hashes: hashes.clone(),
            executable_sha256: hashes[0].clone(),
            excluded_agent_names: vec!["claude-code-acp".into()],
            actual_executable_name: String::new(),
        };
        assert_eq!(
            community_add_check(&inputs).unwrap_err().reason,
            "community_reserved_runtime"
        );
        inputs.executable_sha256 = "f".repeat(64);
        assert!(community_add_check(&inputs).is_ok());
    }

    #[test]
    fn real_iso_add_probes_pinned_binary_isolated_and_writes_json_record() {
        if crate::app_entry::runtime_test_support::bwrap_unavailable() {
            return;
        }
        let (dir, args) = setup("cycle");
        let _ = std::fs::remove_file(sentinel("cycle"));
        let out = run_add(&args, &context(&dir)).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["runtime_id"], "unverified.demo");
        assert_eq!(parsed["version"], "1.2.3");
        assert_eq!(parsed["admission"], "community");
        assert!(!sentinel("cycle").exists(), "candidate escaped isolation");
        let records = wefton_contracts::runtime_list::community::parse_community_admissions(
            &std::fs::read(dir.join("community-admissions.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(records[0].version, "1.2.3");
        assert_eq!(records[0].actor, "human:tester");
        assert!(dir.join("runtimes/community/demo.json").exists());
        // Audit failure rolls the store back.
        let (dir2, args2) = setup("rollback");
        std::fs::create_dir(dir2.join("community-audit.jsonl")).unwrap();
        let err = run_add(&args2, &context(&dir2)).unwrap_err();
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String("io_error".into()))
        );
        assert!(
            !dir2.join("community-admissions.json").exists(),
            "audit failure left admission: {err:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn real_iso_add_refuses_excluded_binary_name_and_bad_pin_and_pattern_miss() {
        // Actual binary named claude-code-acp refuses even with ordinary
        // declared names.
        let (dir, mut args) = setup("executable-name");
        let renamed = dir.join("claude-code-acp");
        std::fs::copy(dir.join("fake-acp"), &renamed).unwrap();
        let pos = args.iter().position(|a| a == "--runtime-binary").unwrap();
        args[pos + 1] = renamed.to_string_lossy().into_owned();
        let err = run_add(&args, &context(&dir)).unwrap_err();
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String("community_excluded_runtime".into())),
            "{err:?}"
        );
        assert!(!dir.join("community-admissions.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
        // A `./pin` pinned file refuses at parse, before any probe/write.
        let (dir2, args2) = setup("pin");
        let m = std::fs::read_to_string(dir2.join("manifest.json"))
            .unwrap()
            .replace(
                "\"pinned_files\":[]",
                "\"pinned_files\":[\"./demo.bundle\"]",
            );
        std::fs::write(dir2.join("manifest.json"), m).unwrap();
        let err = run_add(&args2, &context(&dir2)).unwrap_err();
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String("bad_pinned_file".into())),
            "{err:?}"
        );
        assert!(!dir2.join("community-admissions.json").exists());
        let _ = args2;
        let _ = std::fs::remove_dir_all(&dir2);
        // Version pattern with no match refuses.
        if !crate::app_entry::runtime_test_support::bwrap_unavailable() {
            let (dir3, args3) = setup("pattern");
            let m = std::fs::read_to_string(dir3.join("manifest.json"))
                .unwrap()
                .replace(r"(\\d+\\.\\d+\\.\\d+)", r"nomatch-(\\d+\\.\\d+\\.\\d+)");
            std::fs::write(dir3.join("manifest.json"), m).unwrap();
            let err = run_add(&args3, &context(&dir3)).unwrap_err();
            assert_eq!(
                err.details.get("reason"),
                Some(&JsonValue::String("runtime_version_unsupported".into())),
                "{err:?}"
            );
            assert!(!dir3.join("community-admissions.json").exists());
            let _ = std::fs::remove_dir_all(&dir3);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn real_iso_launcher_and_candidate_observed_at_both_boundaries() {
        if crate::app_entry::runtime_test_support::bwrap_unavailable() {
            return;
        }
        use std::os::unix::fs::PermissionsExt;
        let (dir, mut args) = setup("launcher");
        let wrapper = dir.join("wrapper");
        let log = dir.join("launcher-env");
        std::fs::write(
            &wrapper,
            r#"#!/bin/sh
# dash injects PWD into its own environment; drop it so the observed
# launcher environment is exactly what the parent passed (as with the
# previous python wrapper, which never had it).
unset PWD
log='__WRAPPER_LOG__'
{
    printf '['
    sep=''
    for k in $(env | cut -d= -f1 | grep -v '^LC_CTYPE$' | LC_ALL=C sort); do
        printf "%s'%s'" "$sep" "$k"
        sep=', '
    done
    printf '] %s\n' "$PATH"
} >>"$log"
exec /usr/bin/bwrap "$@"
"#
            .replace("__WRAPPER_LOG__", &log.display().to_string()),
        )
        .unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let script = SCRIPT
            .replace(
                "# CANDIDATE_ENV_CHECK",
                "[ \"${CANDIDATE_CANARY:-}\" = \"inside\" ] || exit 1",
            )
            .replace("__HOST_SENTINEL__", &sentinel("launcher").to_string_lossy());
        std::fs::write(dir.join("fake-acp"), &script).unwrap();
        args[8] = sha256_hex(script.as_bytes());
        std::fs::write(
            dir.join("manifest.json"),
            MANIFEST.replacen(r#""env":{}"#, r#""env":{"CANDIDATE_CANARY":"inside"}"#, 1),
        )
        .unwrap();
        run_add_with(&args, &context(&dir), &wrapper).unwrap();
        assert_eq!(
            std::fs::read_to_string(log).unwrap(),
            "['PATH'] /usr/bin:/bin\n".repeat(2)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn real_iso_admitted_community_runtime_still_plans_its_launch() {
        // The merged tree keeps the community path: an add through the
        // explicit consent flags still yields a community launch plan.
        if crate::app_entry::runtime_test_support::bwrap_unavailable() {
            return;
        }
        let (dir, mut args) = setup("mergeplan");
        // The add stores canonical paths, so resolve symlinks (TMPDIR may
        // carry one) before the add runs.
        let dir = std::fs::canonicalize(&dir).unwrap();
        for flag in ["--manifest", "--runtime-binary"] {
            let at = args.iter().position(|a| a == flag).unwrap() + 1;
            let absolute = std::fs::canonicalize(&args[at]).unwrap();
            args[at] = absolute.to_string_lossy().into_owned();
        }
        let _ = std::fs::remove_file(sentinel("mergeplan"));
        run_add(&args, &context(&dir)).unwrap();
        let inputs = crate::app_entry::runtime_fetch::RuntimeListInputs::try_production(
            std::sync::Arc::new(crate::app_entry::runtime_fetch::NoFetch),
        )
        .unwrap();
        let effective = wefton_contracts::runtime_list::merge::merge(&inputs.floor, None);
        let plan = crate::app_entry::runtime_launch::community_identity(
            &dir.to_string_lossy(),
            &inputs,
            &effective,
            "unverified.demo",
        )
        .expect("the merged tree still plans an admitted community launch");
        assert_eq!(plan.launch.admission, "community");
        assert_eq!(plan.launch.runtime_id, "unverified.demo");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

mod merge_separation_tests {
    #[test]
    fn community_runtime_satisfies_no_official_admission_check() {
        // A community id is admitted only through the community path: the
        // signed-list resolver and the admitted-runtime resolver both
        // refuse it, so it can never borrow a verified admission.
        use wefton_contracts::runtime_list::resolve::{Target, resolve_launch};
        let floor = wefton_contracts::runtime_list::production_floor().unwrap();
        let merged = wefton_contracts::runtime_list::merge::merge(&floor, None);
        let target = Target {
            runtime_id: "unverified.demo",
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        };
        let keys = wefton_contracts::runtime_list::verify::production_npm_keys();
        let refusal = resolve_launch(
            &merged,
            &[],
            &keys,
            "test-data-dir",
            None,
            &target,
            &"0".repeat(64),
            &|_| true,
        )
        .expect_err("no official check admits a community runtime");
        assert_eq!(
            refusal.reason,
            wefton_contracts::runtime_list::LAUNCH_UNVERIFIED
        );
        let state = wefton_testkit::state::FakeStatePorts::new();
        let inputs = crate::app_entry::runtime_fetch::RuntimeListInputs::try_production(
            std::sync::Arc::new(crate::app_entry::runtime_fetch::NoFetch),
        )
        .unwrap();
        let refusal = crate::app_entry::runtime_launch::resolve_admitted(
            &state,
            "test-data-dir",
            &inputs,
            "unverified.demo",
            std::time::SystemTime::now(),
        )
        .expect_err("the official path never resolves a community runtime");
        assert_eq!(
            refusal.reason,
            wefton_contracts::runtime_list::LAUNCH_UNVERIFIED
        );
    }
}
