use wefton_contracts::{dispatch_directives::DispatchContext, proto_vocab::ContextPolicy};
use wefton_session_rules::context::{
    ContextDecisionReason, ContextRequest, PriorContext, context_decision,
};

fn request(task: Option<&str>) -> ContextRequest {
    ContextRequest {
        explicit: None,
        task_id: task.map(str::to_owned),
        prior: PriorContext {
            task_id: Some("prior".into()),
            turn_count: u64::MAX,
            topic_closed: true,
        },
        reviewer: false,
        dispatched: None,
    }
}

#[test]
fn context_compact_for_different_task_comes_from_dispatcher() {
    let mut work = request(Some("next"));
    for (directive, policy, reason) in [
        (None, ContextPolicy::Fresh, ContextDecisionReason::NewTask),
        (
            Some(DispatchContext::New),
            ContextPolicy::Fresh,
            ContextDecisionReason::Dispatcher,
        ),
        (
            Some(DispatchContext::Compact),
            ContextPolicy::Compact,
            ContextDecisionReason::Dispatcher,
        ),
        (
            Some(DispatchContext::Continue),
            ContextPolicy::Continue,
            ContextDecisionReason::Dispatcher,
        ),
    ] {
        work.dispatched = directive;
        let decision = context_decision(&work);
        assert_eq!(decision.policy, policy);
        assert_eq!(decision.reason, reason);
    }
    work.explicit = Some(ContextPolicy::Fresh);
    let decision = context_decision(&work);
    assert_eq!(decision.policy, ContextPolicy::Fresh);
    assert_eq!(decision.decided_by(), "leader");
}

#[test]
fn context_same_task_and_review_are_host_decisions() {
    let mut work = request(Some("prior"));
    work.dispatched = Some(DispatchContext::Compact);
    let decision = context_decision(&work);
    assert_eq!(decision.policy, ContextPolicy::Continue);
    assert_eq!(decision.reason, ContextDecisionReason::SameTask);

    // The leader's explicit word wins over the same-task default: fresh
    // means a new conversation even on the same task.
    work.explicit = Some(ContextPolicy::Fresh);
    let decision = context_decision(&work);
    assert_eq!(decision.policy, ContextPolicy::Fresh);
    assert_eq!(decision.reason, ContextDecisionReason::Explicit);

    work.reviewer = true;
    let decision = context_decision(&work);
    assert_eq!(decision.policy, ContextPolicy::Fresh);
    assert_eq!(decision.reason, ContextDecisionReason::ReviewerFresh);
}

#[test]
fn context_unbound_followup_continues_even_after_a_closed_topic() {
    let decision = context_decision(&request(None));
    assert_eq!(decision.policy, ContextPolicy::Continue);
    assert_eq!(decision.reason, ContextDecisionReason::DefaultContinue);
}
