use wefton_contracts::platform_records::{
    EnforcementCapabilityEvidence, EnforcementCapabilityLevel, GpuJobContainerSemantic,
};

#[test]
fn capability_evidence_carries_gpu_subset() {
    let subset = vec![
        GpuJobContainerSemantic::ResolvedImage,
        GpuJobContainerSemantic::ContainerOnly,
    ];
    let evidence = EnforcementCapabilityEvidence {
        name: "gpu-job-container".into(),
        level: EnforcementCapabilityLevel::Partial,
        evidence_ref: "current-fixture-proof".into(),
        preserved_gpu_semantics: subset.clone(),
    };
    let cloned = evidence.clone();
    assert_eq!(cloned, evidence);
    assert_eq!(cloned.preserved_gpu_semantics, subset);
    let mut reordered = cloned;
    reordered.preserved_gpu_semantics.reverse();
    assert_ne!(reordered, evidence);
}
