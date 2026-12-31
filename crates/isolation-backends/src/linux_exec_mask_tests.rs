#[cfg(all(test, target_os = "linux"))]
mod launcher_mask_tests {
    use super::{attach_setup_stderr, retry_backoff_for_setup};

    fn setup_refusal() -> wefton_contracts::platform_records::PlatformError {
        use wefton_contracts::platform_records::{PlatformErrorClass, PlatformScope};
        wefton_contracts::platform_records::PlatformError {
            interface_revision: "test".into(),
            schema_version: 1,
            request_id: "req-1".into(),
            scope: PlatformScope {
                os: "linux".into(),
                user_identity: "uid:1".into(),
                data_dir_identity: "/data".into(),
                project_id: None,
            },
            class: PlatformErrorClass::Unconfirmed,
            reason_code: "bubblewrap_setup_failed".into(),
            retryable: false,
            deadline_exceeded: false,
            phase: "linux_spawn".into(),
            owned_identity: None,
            message_key: String::new(),
            message_args: Default::default(),
            remedy_key: String::new(),
        }
    }

    #[test]
    fn setup_stderr_is_attached_and_bounded() {
        let mut refusal = setup_refusal();
        attach_setup_stderr(&mut refusal, None);
        assert!(!refusal.message_args.contains_key("bwrap_stderr"));
        attach_setup_stderr(&mut refusal, Some("   \n  ".into()));
        assert!(!refusal.message_args.contains_key("bwrap_stderr"));
        let tail = "bwrap: Creating new namespace failed: Resource temporarily unavailable";
        attach_setup_stderr(
            &mut refusal,
            Some(format!("{}{}", "noise ".repeat(1024), tail)),
        );
        let kept = refusal
            .message_args
            .get("bwrap_stderr")
            .and_then(|value| match value {
                wefton_foundation::core_error::JsonValue::String(text) => Some(text.clone()),
                _ => None,
            })
            .expect("sandbox stderr must be attached");
        assert!(kept.ends_with(tail), "{kept:?}");
        assert!(kept.len() <= 2048, "{kept:?}");
    }

    #[test]
    fn a_failed_setup_is_built_again_at_most_twice_inside_the_deadline() {
        use std::time::Duration;
        let wait = |reason, scope, oom, attempt, remaining| {
            retry_backoff_for_setup(reason, scope, oom, attempt, remaining, 500)
        };
        let failed = "bubblewrap_setup_failed";
        // Without proven memory pressure a second look needs no wait: an
        // empty stderr proves nothing by itself.
        for oom in [None, Some(0)] {
            for attempt in [0, 1] {
                assert_eq!(
                    wait(failed, None, oom, attempt, 60_000),
                    Some(Duration::from_millis(100))
                );
            }
            assert_eq!(wait(failed, None, oom, 2, 60_000), None);
        }
        // Memory pressure comes in waves: the manager's word or the
        // kernel's count above zero.
        for (scope, oom) in [(Some("oom-kill"), None), (None, Some(1)), (None, Some(4))] {
            assert_eq!(
                wait(failed, scope, oom, 0, 60_000),
                Some(Duration::from_secs(1))
            );
            assert_eq!(
                wait(failed, scope, oom, 1, 60_000),
                Some(Duration::from_secs(2))
            );
            assert_eq!(wait(failed, scope, oom, 2, 60_000), None);
        }
        assert_eq!(wait(failed, None, Some(2), 0, 11_000), None);
        assert_eq!(
            wait("outer_bubblewrap_unverified", None, Some(2), 0, 60_000),
            None
        );
    }

    #[test]
    fn a_check_that_ran_out_of_time_is_not_a_verdict() {
        use super::refusal_reason;
        for (exited, timed_out, reason) in [
            (false, true, "outer_bubblewrap_check_timeout"),
            (false, false, "outer_bubblewrap_unverified"),
            (true, true, "bubblewrap_setup_failed"),
        ] {
            assert_eq!(refusal_reason(exited, timed_out), reason);
        }
    }

    #[test]
    fn muse_prompt_path_is_unique_per_launch() {
        use super::runtime_argv;
        use std::path::PathBuf;
        let executable = wefton_execution_ports::linux_launch_inputs::LinuxExecutableValues {
            bubblewrap_host_executable: PathBuf::from("/usr/bin/bwrap"),
            runtime_guest_executable: PathBuf::from("/opt/wefton/muse"),
            runtime_executable_identity: String::new(),
            installation_mounts: Vec::new(),
        };
        let profile = wefton_execution_ports::linux_launch_inputs::LinuxProfileValues {
            profile_revision_ref: "native-catalog:meta.muse:one-shot".into(),
            executable_ref: "install:muse".into(),
            argv_template: wefton_contracts::runtime_start::linux_argv("meta.muse"),
            cwd_alias: PathBuf::new(),
            state_ref: String::new(),
            state_destination: PathBuf::new(),
            state_home_env: String::new(),
            sign_in: wefton_execution_ports::linux_launch_inputs::LinuxSignInSpec {
                destination: PathBuf::new(),
                state_link: PathBuf::new(),
                link_target: PathBuf::new(),
                refresh_access:
                    wefton_execution_ports::linux_launch_inputs::LinuxMountAccess::ReadOnly,
            },
            extra_read_refs: Vec::new(),
            extra_write_refs: Vec::new(),
            extra_enumeration_refs: Vec::new(),
            env_fixes: Default::default(),
            additional_env_fixes: Default::default(),
            guest_path: String::new(),
            transport_settings_ref: String::new(),
        };
        let (_, first) = runtime_argv(&executable, &profile, None, None).unwrap();
        let ember = wefton_contracts::wire_model::WireModelId::resolve(
            "meta.muse",
            &[],
            Some("muse-ember-1.1"),
        );
        let (_, second) = runtime_argv(&executable, &profile, ember.as_ref(), Some("low")).unwrap();
        let prompt_of = |argv: &[String]| {
            argv.iter()
                .find(|arg| arg.starts_with("/tmp/wefton-muse-prompt"))
                .cloned()
                .expect("a prompt path per launch")
        };
        assert_ne!(prompt_of(&first), prompt_of(&second));
        for argv in [&first, &second] {
            assert!(
                !argv.iter().any(|arg| arg == "/tmp/wefton-muse-prompt"),
                "no fixed prompt path may survive: {argv:?}"
            );
            let staging = &argv[2];
            assert!(staging.contains("rm -f"), "{staging}");
            assert!(!staging.contains("set -C"), "{staging}");
        }
        // An unnamed launch omits both flags. A named launch carries
        // its model and level on the program's own flags.
        let pair_of = |argv: &[String]| {
            let model = argv
                .iter()
                .position(|arg| arg == "--model")
                .and_then(|at| argv.get(at + 1).cloned());
            let effort = argv
                .iter()
                .position(|arg| arg == "--reasoning-effort")
                .and_then(|at| argv.get(at + 1).cloned());
            (model, effort)
        };
        assert_eq!(pair_of(&first), (None, None));
        assert_eq!(
            pair_of(&second),
            (Some("muse-ember-1.1".to_owned()), Some("low".to_owned()))
        );
    }
}
