//! Tests for authorization rechecks after slow work.
//!
//! The change moves slow work out from under the machine-wide
//! `locks/effect-authorization.lock` at three sites
//! (`host_retained::attach`, `bootstrap::create_and_admit`,
//! `turn_invocation::issue_host_turn`). These tests pin the guard shape and
//! the check/re-check contract the change relies on.

use super::super::*;
use super::tests::{Admission, TestAdmission, TestLifecycle, obligations, run_context};
use super::{AdmissionInputs, AdmissionRequest, BootstrapPermit, FreshWork, create_and_admit};
use std::sync::atomic::{AtomicUsize, Ordering};

/// `with_effect` that passes the pre-check and refuses the re-check, as a
/// suspend/revoke/lease-move between prepare and re-check would.
struct RevokeOnRecheck {
    calls: AtomicUsize,
}

impl wefton_feature_ports::intake::EffectAuthorization for RevokeOnRecheck {
    fn authorize_effect(
        &self,
        _: &str,
        _: &str,
        _: &wefton_feature_ports::intake::EffectScope,
    ) -> Result<wefton_feature_ports::intake::EffectEvidence, WeftonError> {
        panic!("already authorized")
    }
    fn with_effect(
        &self,
        _: &wefton_feature_ports::intake::EffectEvidence,
        _: &str,
        _: &str,
        _: &wefton_feature_ports::intake::EffectScope,
        effect: &mut dyn FnMut() -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            effect()
        } else {
            Err(conflict("authorization_revision_changed"))
        }
    }
    fn with_native_writer(
        &self,
        _: &wefton_feature_ports::intake::EffectEvidence,
        _: &str,
        _: &wefton_feature_ports::intake::EffectScope,
        _: &[wefton_feature_ports::intake::EffectScope],
        _: &mut dyn FnMut() -> Result<
            wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            WeftonError,
        >,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        panic!("unexpected writer")
    }
}

/// `with_effect` that always passes (a healthy authorization).
struct AlwaysPass {
    calls: AtomicUsize,
}

impl wefton_feature_ports::intake::EffectAuthorization for AlwaysPass {
    fn authorize_effect(
        &self,
        _: &str,
        _: &str,
        _: &wefton_feature_ports::intake::EffectScope,
    ) -> Result<wefton_feature_ports::intake::EffectEvidence, WeftonError> {
        panic!("already authorized")
    }
    fn with_effect(
        &self,
        _: &wefton_feature_ports::intake::EffectEvidence,
        _: &str,
        _: &str,
        _: &wefton_feature_ports::intake::EffectScope,
        effect: &mut dyn FnMut() -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        effect()
    }
    fn with_native_writer(
        &self,
        _: &wefton_feature_ports::intake::EffectEvidence,
        _: &str,
        _: &wefton_feature_ports::intake::EffectScope,
        _: &[wefton_feature_ports::intake::EffectScope],
        _: &mut dyn FnMut() -> Result<
            wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            WeftonError,
        >,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        panic!("unexpected writer")
    }
}

fn break_scope() -> wefton_feature_ports::intake::EffectScope {
    wefton_feature_ports::intake::EffectScope {
        project_id: Some("p1".into()),
        task_id: None,
        workspace_root: None,
        workspace_identity: None,
        resource: Some("a1".into()),
        runtime_id: Some("runtime.r".into()),
        plugin_id: None,
        run_id: None,
    }
}

fn break_evidence(
    scope: &wefton_feature_ports::intake::EffectScope,
) -> wefton_feature_ports::intake::EffectEvidence {
    wefton_feature_ports::intake::EffectEvidence {
        decision_id: "decision".into(),
        principal: "agent:a1".into(),
        operation: wefton_policy_rules::rbac::SESSION_RUN_ACTION.into(),
        scope: scope.clone(),
        authorization_revision: 1,
    }
}

/// The re-check must refuse an admission whose authorization moved while it
/// prepared, after exactly two guard calls, with the reservation recorded so
/// the outer flow can refund; a retry after the authorization heals must
/// reuse the committed work instead of failing or double-admitting.
#[test]
fn break_p1_bootstrap_recheck_refuses_mid_prepare_revocation() {
    let store = super::super::tests::FakeStore::default();
    let obligations = obligations();
    let host_context = run_context();
    let owner = TestLifecycle {
        store: Some(&store),
        revision: 0,
    };
    let scope = super::super::tests::work("old", None).scope;
    let seed = crate::session_command::work_origin::WorkSeed {
        scope: &scope,
        project: "p1",
        agent: "a1",
        runtime: "runtime.r",
        run: "run",
        session: "s1",
        turn: "t1",
        message: "m1",
        context_ref: "context",
        mode: "agent",
        task_ids: &[],
    };
    let permit = BootstrapPermit {
        continuity: None,
        run_context: &host_context,
        obligations: &obligations,
        stop_owner: &owner,
        fresh_work: Some(FreshWork { seed: &seed }),
    };
    let prompt = vec!["m1".into(), "m2".into()];
    let scope = break_scope();
    let evidence = break_evidence(&scope);
    let admission = Admission(std::sync::Mutex::new(TestAdmission {
        fail: std::cell::Cell::new(false),
        over_limit: std::cell::Cell::new(false),
        calls: std::cell::Cell::new(0),
    }));
    let pool = wefton_contracts::model_ids::SeatPool::new("runtime.r", None, None, None);
    let revoking = RevokeOnRecheck {
        calls: AtomicUsize::new(0),
    };
    let reserved = std::cell::Cell::new(false);
    let mut input = super::super::tests::input();
    input.work = None;
    let failure = create_and_admit(
        &store,
        &store,
        input.clone(),
        &permit,
        true,
        AdmissionInputs {
            pool: &pool,
            request: AdmissionRequest {
                session: "s1",
                turn: "t1",
                message: "m1",
                prompt: &prompt,
            },
            actor: "agent:a1",
            clock: super::super::tests::clock(),
            admission: &admission,
            reserved: &|_| {
                reserved.set(true);
            },
            effects: &revoking,
            evidence: &evidence,
            scope: &scope,
            capability: &|_| Ok(Vec::new()),
            run: "run",
            task: None,
        },
        &mut || Ok(()),
    )
    .err()
    .expect("re-check must refuse the revoked admission");
    assert_eq!(
        failure.details.get("reason"),
        Some(&s("authorization_revision_changed")),
        "the refusal must be the re-check's, not prepare's: {failure:?}"
    );
    assert_eq!(
        revoking.calls.load(Ordering::SeqCst),
        2,
        "pre-check then re-check, exactly"
    );
    assert!(
        reserved.get(),
        "the reservation must be recorded so the outer flow refunds it"
    );
    let row = store
        .get(COLLECTION, &key("p1", "s1", "t1"))
        .unwrap()
        .expect("prepare committed before the re-check refused");
    let original = decode_work_identity(row.fields.get("work_identity")).unwrap();
    assert_eq!(admission.0.lock().unwrap().calls.get(), 1);
    // The authorization heals (resume with a fresh revision is a new attempt
    // in production; here the guard simply passes again): the same ids must
    // reuse the committed work with one more admission, not fail or fork.
    let healed = AlwaysPass {
        calls: AtomicUsize::new(0),
    };
    let admitted = create_and_admit(
        &store,
        &store,
        input,
        &permit,
        false,
        AdmissionInputs {
            pool: &pool,
            request: AdmissionRequest {
                session: "s1",
                turn: "t1",
                message: "m1",
                prompt: &prompt,
            },
            actor: "agent:a1",
            clock: super::super::tests::clock(),
            admission: &admission,
            reserved: &|_| {},
            effects: &healed,
            evidence: &evidence,
            scope: &scope,
            capability: &|_| Ok(Vec::new()),
            run: "run",
            task: None,
        },
        &mut || Ok(()),
    )
    .expect("retry after heal must reuse the committed context");
    assert_eq!(admitted.work, original);
    assert_eq!(admitted.admission.reservation_id(), "reservation");
    assert_eq!(healed.calls.load(Ordering::SeqCst), 2);
    assert_eq!(admission.0.lock().unwrap().calls.get(), 2);
}

// --- Guard-shape tripwires: the file-level co-occurrence check in
// `ea_effect_suspension_every_vendor_entry_has_a_start_guard` stays green
// when a vendor call moves out of its guard, so these pin the shape.

// Production source is embedded, not read: `std::fs` is restricted in this
// layer (check-src S2). Paths are relative to this file.
fn src_str(relative: &str) -> &'static str {
    match relative {
        "src/session_command/host_retained.rs" => include_str!("../../host_retained.rs"),
        "src/session_command/turn_context/bootstrap.rs" => include_str!("../bootstrap.rs"),
        "src/session_command/turn_invocation.rs" => include_str!("../../turn_invocation.rs"),
        _ => panic!("unknown production source: {relative}"),
    }
}

/// Byte extent of the call starting at `call` (the callee name offset):
/// from the opening `(` to its match, skipping strings and line comments.
fn call_extent(src: &str, call: usize) -> (usize, usize) {
    let bytes = src.as_bytes();
    let open = src[call..].find('(').expect("call has args") + call;
    let mut depth = 0usize;
    let mut i = open;
    let mut string = false;
    let mut line_comment = false;
    while i < bytes.len() {
        let b = bytes[i];
        if line_comment {
            if b == b'\n' {
                line_comment = false;
            }
            i += 1;
            continue;
        }
        if string {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'"' {
                string = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' => string = true,
            b'/' if bytes.get(i + 1) == Some(&b'/') => line_comment = true,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return (call, i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    panic!("unbalanced call at {call}")
}

fn guard_extents(src: &str, callee: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(found) = src[from..].find(callee) {
        let call = from + found;
        out.push(call_extent(src, call));
        from = out.last().unwrap().1;
    }
    out
}

/// The compensated shape at the spawn: a suspension pre-check under the
/// start lock, the spawn outside it, and a re-check immediately after
/// that ends the just-spawned child on a hit. The spawn must sit
/// strictly between the two guard extents, inside neither: nested
/// under a guard it serializes concurrent starts until waiters time
/// out; after the re-check a suspension racing the spawn stops nothing.
#[test]
fn break_p1_attach_spawn_sits_between_precheck_and_recheck() {
    let src = src_str("src/session_command/host_retained.rs");
    let guards = guard_extents(src, "with_turn_start(");
    assert_eq!(
        guards.len(),
        2,
        "attach: exactly a pre-check and a post-spawn re-check, found {:?}",
        guards.len()
    );
    for &(start, end) in &guards {
        assert!(
            src[start..end].contains("fence.check()"),
            "attach: guard extent must stay a pure check: {}",
            &src[start..end.min(start + 200)]
        );
    }
    let spawn = src
        .find("backend.spawn(")
        .expect("attach must keep its sandbox spawn");
    assert!(
        guards[0].1 < spawn && spawn < guards[1].0,
        "attach: backend.spawn at byte {spawn} must sit between pre-check {:?} \
         and re-check {:?}, inside neither",
        guards[0],
        guards[1]
    );
}

/// The compensated shape: slow work between a pre-check and a re-check.
/// Each guard call must be a pure check (`Ok(())`), and the slow section
/// must sit strictly between the two guard extents.
fn assert_check_prepare_recheck(src: &str, file: &str, slow: &str) {
    let guards = guard_extents(src, "with_effect(");
    assert_eq!(
        guards.len(),
        2,
        "{file}: exactly a pre-check and a re-check, found {:?}",
        guards.len()
    );
    for &(start, end) in &guards {
        assert!(
            src[start..end].contains("Ok(())"),
            "{file}: guard extent must stay a pure check: {}",
            &src[start..end.min(start + 200)]
        );
    }
    let slow_pos = src
        .find(slow)
        .unwrap_or_else(|| panic!("{file}: {slow} moved?"));
    assert!(
        guards[0].1 < slow_pos && slow_pos < guards[1].0,
        "{file}: {slow} at {slow_pos} must sit between pre-check {:?} and re-check {:?}",
        guards[0],
        guards[1]
    );
}

#[test]
fn break_p1_bootstrap_prepare_sits_between_precheck_and_recheck() {
    let src = src_str("src/session_command/turn_context/bootstrap.rs");
    // Only the production admission is compensated; the test fakes in the
    // same file define their own `with_effect`.
    let start = src
        .find("pub(super) fn create_and_admit")
        .expect("production admission moved?");
    let end = src[start..]
        .find("fn continuity_matches")
        .expect("production admission end moved?")
        + start;
    assert_check_prepare_recheck(&src[start..end], "bootstrap.rs", "create_first_inner(");
}

#[test]
fn break_p1_issue_prepare_sits_between_precheck_and_recheck() {
    let src = src_str("src/session_command/turn_invocation.rs");
    // The test-only sibling keeps the nested shape; only the production
    // path is compensated.
    let start = src
        .find("pub(super) fn issue_host_turn")
        .expect("production issuance moved?");
    let end = src[start..]
        .find("fn admit_without_session")
        .expect("production issuance end moved?")
        + start;
    assert_check_prepare_recheck(&src[start..end], "turn_invocation.rs", "prepare_turn(");
}
