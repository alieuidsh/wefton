//! ACCEPTANCE:

use wefton_review::review::ledger::{Diagnosis, Finding, FindingFault, root_cause_classes};

#[test]
fn supplied_classes_are_sorted_and_deduplicated() {
    let finding = |class: &str| Finding {
        id: String::new(),
        text: String::new(),
        evidence_ref: String::new(),
        dimension: None,
        severity: String::new(),
        root_cause_class: class.to_owned(),
        fault: FindingFault::Unknown,
        diagnosis: Diagnosis::Reported,
        actor: String::new(),
        quote: String::new(),
        location: String::new(),
        rule_id: String::new(),
        acceptance: false,
        provenance: Vec::new(),
    };
    let findings = [finding("windows"), finding("logic"), finding("windows")];
    assert_eq!(root_cause_classes(&findings), ["logic", "windows"]);
}
