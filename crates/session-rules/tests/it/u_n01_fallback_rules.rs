use wefton_contracts::platform_recovery_records::EffectEvidence;
use wefton_session_rules::recovery_decision::fallback_allowed;

#[test]
fn f_control() {
    let got = fallback_allowed(EffectEvidence::NotSent, true, true);
    let want = true;
    assert!(got == want, "eligible fallback must be allowed");
}

#[test]
fn f_accepted() {
    let control = fallback_allowed(EffectEvidence::NotSent, true, true);
    let accepted = true;
    assert!(control == accepted, "eligible fallback must be allowed");
    let got = fallback_allowed(EffectEvidence::Accepted, true, true);
    let want = false;
    assert!(got == want, "changed evidence must refuse fallback");
}

#[test]
fn f_unknown() {
    let control = fallback_allowed(EffectEvidence::NotSent, true, true);
    let accepted = true;
    assert!(control == accepted, "eligible fallback must be allowed");
    let got = fallback_allowed(EffectEvidence::Unknown, true, true);
    let want = false;
    assert!(got == want, "changed evidence must refuse fallback");
}

#[test]
fn f_settled() {
    let control = fallback_allowed(EffectEvidence::NotSent, true, true);
    let accepted = true;
    assert!(control == accepted, "eligible fallback must be allowed");
    let got = fallback_allowed(EffectEvidence::Settled, true, true);
    let want = false;
    assert!(got == want, "changed evidence must refuse fallback");
}

#[test]
fn f_unconfirmed_tree() {
    let control = fallback_allowed(EffectEvidence::NotSent, true, true);
    let accepted = true;
    assert!(control == accepted, "eligible fallback must be allowed");
    let got = fallback_allowed(EffectEvidence::NotSent, false, true);
    let want = false;
    assert!(got == want, "changed evidence must refuse fallback");
}

#[test]
fn f_unsafe_replay() {
    let control = fallback_allowed(EffectEvidence::NotSent, true, true);
    let accepted = true;
    assert!(control == accepted, "eligible fallback must be allowed");
    let got = fallback_allowed(EffectEvidence::NotSent, true, false);
    let want = false;
    assert!(got == want, "changed evidence must refuse fallback");
}

#[test]
fn f_exhaustive() {
    let control = fallback_allowed(EffectEvidence::NotSent, true, true);
    let accepted = true;
    assert!(control == accepted, "eligible fallback must be allowed");
    let cases = [
        (EffectEvidence::NotSent, false, false, false),
        (EffectEvidence::NotSent, false, true, false),
        (EffectEvidence::NotSent, true, false, false),
        (EffectEvidence::NotSent, true, true, true),
        (EffectEvidence::Accepted, false, false, false),
        (EffectEvidence::Accepted, false, true, false),
        (EffectEvidence::Accepted, true, false, false),
        (EffectEvidence::Accepted, true, true, false),
        (EffectEvidence::Settled, false, false, false),
        (EffectEvidence::Settled, false, true, false),
        (EffectEvidence::Settled, true, false, false),
        (EffectEvidence::Settled, true, true, false),
        (EffectEvidence::Unknown, false, false, false),
        (EffectEvidence::Unknown, false, true, false),
        (EffectEvidence::Unknown, true, false, false),
        (EffectEvidence::Unknown, true, true, false),
    ];
    assert!(
        cases.len() == 16,
        "all effect and boolean combinations are present",
    );
    for (effect, tree, replay, want) in cases {
        let got = fallback_allowed(effect, tree, replay);
        assert!(got == want, "fallback must match the independent table");
    }
}
