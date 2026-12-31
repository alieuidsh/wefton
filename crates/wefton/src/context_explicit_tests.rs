use super::collect_with_context_record;
use super::context_record_tests::{ScriptedSessions, argv, rig};
use wefton_contracts::proto_vocab::ContextPolicy;
use wefton_service::core_context_policy as policy;

#[test]
fn session_run_leaves_the_stored_context_policy_to_host_admission() {
    for stored in [ContextPolicy::Continue, ContextPolicy::Fresh] {
        let rig = rig();
        policy::write_explicit_policy(rig.state.as_ref(), "u1", Some(&stored), &|_| None).unwrap();
        let sessions = ScriptedSessions::succeeding();
        collect_with_context_record(
            &argv(&[
                "session", "run", "--once", "--agent", "u1", "--run-id", "t1",
            ]),
            &rig.context,
            rig.state.as_ref(),
            &sessions,
            &rig.handles,
            || Ok(()),
        )
        .unwrap();
        assert_eq!(sessions.seen()[0].context, None, "{stored:?}");
        assert_eq!(
            policy::read_explicit_policy(rig.state.as_ref(), "u1", &|_| None).unwrap(),
            Some(stored),
        );
    }
}

#[test]
fn a_run_with_a_context_flag_is_counted() {
    for flags in [&["--fresh"][..], &["--context", "continue"][..]] {
        let rig = rig();
        let mut words = argv(&["session", "run", "--once", "--agent", "u1"]);
        words.extend(argv(flags));
        collect_with_context_record(
            &words,
            &rig.context,
            rig.state.as_ref(),
            &ScriptedSessions::succeeding(),
            &rig.handles,
            || Ok(()),
        )
        .unwrap();
        let prior = policy::read_context_state(rig.state.as_ref(), "u1", &|_| None).unwrap();
        assert_eq!(prior.turn_count, 1, "{flags:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_last_project_flag_selects_the_project() {
    let rig = rig();
    for words in [
        &["session", "run", "--project", "a", "--project", "b"][..],
        &["session", "run", "--project=b"][..],
        &["session", "run", "--project", "a", "--project=b"][..],
    ] {
        let (project, context) = super::scoped(&argv(words), &rig.context).unwrap();
        assert_eq!(project.as_deref(), Some("b"), "{words:?}");
        assert_eq!(context.project.as_deref(), Some("b"), "{words:?}");
    }
}
